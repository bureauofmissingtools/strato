#![allow(missing_docs)]

use std::fs;

use camino::{Utf8Path, Utf8PathBuf};
use strato_cache::{CacheArtifact, CacheArtifactKind, CacheStorage, StorageKey, sha256_hex};
use strato_core::{AnalysisOptions, ConfigSource};
use tempfile::TempDir;

fn write(path: &Utf8Path, text: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent");
    }
    fs::write(path, text).expect("write file");
}

fn project() -> (TempDir, Utf8PathBuf) {
    let temp = tempfile::tempdir().expect("tempdir");
    let root = Utf8PathBuf::from_path_buf(temp.path().to_path_buf()).expect("utf8 tempdir");
    write(
        &root.join("main.py"),
        "import time\n\nasync def handler():\n    time.sleep(1)\n",
    );
    (temp, root)
}

fn analyze(root: &Utf8Path, cache_enabled: Option<bool>, clear_cache: bool) -> serde_json::Value {
    strato_core::analyze_path_with_options(
        root.as_std_path(),
        &AnalysisOptions {
            cache_enabled,
            clear_cache,
            ..AnalysisOptions::defaults()
        },
    )
    .expect("analysis succeeds")
    .report
    .to_json_value()
}

fn storage(root: &Utf8Path) -> CacheStorage {
    CacheStorage::new(root.join(".strato_cache"))
}

fn syntax_key(root: &Utf8Path, file_name: &str) -> StorageKey {
    storage(root)
        .read_manifest()
        .expect("read manifest")
        .expect("manifest exists")
        .entries
        .keys()
        .find(|key| key.kind == CacheArtifactKind::Syntax && key.key.ends_with(file_name))
        .cloned()
        .expect("syntax key exists")
}

#[test]
fn fresh_and_cached_runs_produce_identical_diagnostics_and_warnings() {
    let (_temp, root) = project();

    let fresh = analyze(&root, Some(false), true);
    let cached_seed = analyze(&root, Some(true), true);
    let cached_hit = analyze(&root, Some(true), false);

    assert_eq!(fresh["diagnostics"], cached_seed["diagnostics"]);
    assert_eq!(fresh["warnings"], cached_seed["warnings"]);
    assert_eq!(cached_seed["diagnostics"], cached_hit["diagnostics"]);
    assert_eq!(cached_seed["warnings"], cached_hit["warnings"]);
}

#[test]
fn cache_hit_reuses_permitted_syntax_artifact() {
    let (_temp, root) = project();

    let seeded = analyze(&root, Some(true), true);
    let artifact = storage(&root)
        .read(&syntax_key(&root, "main.py"))
        .expect("read cache")
        .expect("syntax artifact exists");
    let CacheArtifact::Syntax(cached) = artifact else {
        panic!("expected syntax cache artifact");
    };
    let cached_hit = analyze(&root, Some(true), false);

    assert_eq!(seeded["diagnostics"], cached_hit["diagnostics"]);
    assert_eq!(cached.syntax.call_sites[0].expression, "time.sleep(1)");
}

#[test]
fn cache_invalidates_when_file_content_hash_changes() {
    let (_temp, root) = project();
    analyze(&root, Some(true), true);
    let old_hash = sha256_hex(
        fs::read(root.join("main.py"))
            .expect("read original")
            .as_slice(),
    );

    write(
        &root.join("main.py"),
        "import time\n\nasync def handler():\n    time.sleep(2)\n",
    );
    analyze(&root, Some(true), false);
    let artifact = storage(&root)
        .read(&syntax_key(&root, "main.py"))
        .expect("read cache")
        .expect("syntax artifact exists");
    let CacheArtifact::Syntax(cached) = artifact else {
        panic!("expected syntax cache artifact");
    };

    assert_ne!(cached.content_hash, old_hash);
    assert_eq!(
        cached.content_hash,
        sha256_hex(
            fs::read(root.join("main.py"))
                .expect("read changed")
                .as_slice()
        )
    );
}

#[test]
fn cache_manifest_tracks_added_and_deleted_files() {
    let (_temp, root) = project();
    analyze(&root, Some(true), true);
    let original = storage(&root)
        .read_manifest()
        .expect("read manifest")
        .expect("manifest exists");

    write(&root.join("helper.py"), "def helper():\n    return 1\n");
    analyze(&root, Some(true), false);
    let with_added = storage(&root)
        .read_manifest()
        .expect("read manifest")
        .expect("manifest exists");

    fs::remove_file(root.join("helper.py")).expect("delete helper");
    analyze(&root, Some(true), false);
    let after_delete = storage(&root)
        .read_manifest()
        .expect("read manifest")
        .expect("manifest exists");

    assert_eq!(original.entries.len() + 1, with_added.entries.len());
    assert_eq!(original.entries.len(), after_delete.entries.len());
}

#[test]
fn reporting_options_do_not_invalidate_syntax() {
    let (_temp, root) = project();
    let config = root.join("pyproject.toml");
    write(
        &config,
        "[tool.strato]\nintervention_strategy = \"first-party-deepest\"\n",
    );
    let options = |clear_cache| AnalysisOptions {
        config: ConfigSource::Path(config.clone().into_std_path_buf()),
        cache_enabled: Some(true),
        clear_cache,
        ..AnalysisOptions::defaults()
    };
    strato_core::analyze_path_with_options(root.as_std_path(), &options(true)).expect("analysis");
    let before = storage(&root)
        .read_manifest()
        .expect("read manifest")
        .expect("manifest exists");

    write(
        &config,
        "[tool.strato]\nintervention_strategy = \"async-boundary\"\n",
    );
    strato_core::analyze_path_with_options(root.as_std_path(), &options(false)).expect("analysis");
    let after = storage(&root)
        .read_manifest()
        .expect("read manifest")
        .expect("manifest exists");

    assert_eq!(before, after);
    write(&config, "[tool.strato]\npython_version='3.10'\n");
    strato_core::analyze_path_with_options(root.as_std_path(), &options(false)).expect("analysis");
    let changed = storage(&root).read_manifest().unwrap().unwrap();
    assert_ne!(before.config_hash, changed.config_hash);
}

#[test]
fn cache_invalidates_when_strato_version_changes() {
    let (_temp, root) = project();
    analyze(&root, Some(true), true);
    let mut manifest = storage(&root)
        .read_manifest()
        .expect("read manifest")
        .expect("manifest exists");
    manifest.strato_version = "old-version".to_string();
    storage(&root)
        .write_manifest(&manifest)
        .expect("write old manifest");

    analyze(&root, Some(true), false);
    let refreshed = storage(&root)
        .read_manifest()
        .expect("read manifest")
        .expect("manifest exists");

    assert_eq!(refreshed.strato_version, strato_core::STRATO_VERSION);
}

#[test]
fn clear_cache_invalidates_only_owned_files() {
    let (_temp, root) = project();
    analyze(&root, Some(true), true);
    let stale = root.join(".strato_cache").join("stale.txt");
    write(&stale, "stale");

    let key = syntax_key(&root, "main.py");
    storage(&root).clear().unwrap();
    assert!(storage(&root).read_manifest().unwrap().is_none());
    assert!(storage(&root).read(&key).unwrap().is_none());
    analyze(&root, Some(true), true);
    assert_eq!(fs::read_to_string(stale).unwrap(), "stale");
    assert!(
        storage(&root)
            .read_manifest()
            .expect("read manifest")
            .is_some()
    );
}

#[test]
fn clear_does_not_remove_files_in_a_configured_sibling_directory() {
    let (_temp, root) = project();
    let other = root.join("files");
    write(&other.join("manifest.bin"), "not a cache");
    write(&other.join("strato-v2/manifest.bin"), "also not a cache");
    let project = root.join("project");
    write(
        &project.join("pyproject.toml"),
        "[tool.strato]\ncache_dir='../files'\n",
    );
    write(&project.join("main.py"), "pass");
    analyze(&project, Some(false), true);
    analyze(&project, Some(true), true);
    assert_eq!(
        fs::read_to_string(other.join("strato-v2/manifest.bin")).unwrap(),
        "also not a cache"
    );
    assert_eq!(
        fs::read_to_string(other.join("manifest.bin")).unwrap(),
        "not a cache"
    );
}

#[test]
fn warm_cache_preserves_identical_files_with_colliding_flattened_paths() {
    let (_temp, root) = project();
    write(
        &root.join("main.py"),
        "from a.b import slow\nasync def handler(): slow()\n",
    );
    write(&root.join("a/__init__.py"), "");
    for name in ["a/b.py", "a_b.py"] {
        write(&root.join(name), "import time\ndef slow(): time.sleep(1)\n");
    }
    let cold = analyze(&root, Some(true), true);
    assert_eq!(cold["diagnostics"].as_array().unwrap().len(), 1);
    assert_eq!(analyze(&root, Some(true), false), cold);
    assert_eq!(analyze(&root, Some(false), false), cold);

    // Even a matching content hash cannot authorize a different source path.
    let wrong = storage(&root)
        .read(&syntax_key(&root, "a_b.py"))
        .unwrap()
        .unwrap();
    storage(&root)
        .write(&syntax_key(&root, "b.py"), &wrong)
        .unwrap();
    assert_eq!(analyze(&root, Some(true), false), cold);
}

#[test]
fn corrupt_cache_is_a_miss_and_is_repaired() {
    let (_temp, root) = project();
    let cold = analyze(&root, Some(true), true);
    let namespace = root.join(".strato_cache/strato-v2");
    for entry in fs::read_dir(namespace).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none() {
            continue;
        }
        fs::write(&path, b"corrupt").unwrap();
        assert_eq!(analyze(&root, Some(true), false), cold);
        assert_ne!(fs::read(&path).unwrap(), b"corrupt");
    }
}

#[cfg(unix)]
#[test]
fn symlinked_cache_namespace_is_rejected() {
    let (_temp, root) = project();
    let target = root.join("important");
    fs::create_dir(&target).unwrap();
    fs::create_dir(root.join(".strato_cache")).unwrap();
    std::os::unix::fs::symlink(&target, root.join(".strato_cache/strato-v2")).unwrap();
    let storage = storage(&root);
    assert!(storage.clear().is_err());
    assert!(
        storage
            .write_manifest(&strato_cache::CacheManifest::new(1))
            .is_err()
    );
    assert_eq!(fs::read_dir(target).unwrap().count(), 0);
}

#[test]
fn sibling_stubs_use_their_canonical_hash_across_edits_and_renames() {
    let (_temp, root) = project();
    let app = root.join("app");
    let stub = root.join("types/client.pyi");
    write(
        &app.join("pyproject.toml"),
        "[tool.strato]\nsrc_roots=['src']\nstub_paths=['../types']\n",
    );
    write(
        &app.join("src/main.py"),
        "import client\nasync def handler(): client.fetch()\n",
    );

    let safe = "def fetch() -> None: ...\n";
    let slow = "from strato import blocking\n@blocking\ndef fetch() -> None: ...\n";
    for (source, count) in [(safe, 0), (slow, 1), (safe, 0), (slow, 1)] {
        write(&stub, source);
        let edited = analyze(&app, Some(true), false);
        assert_eq!(edited["diagnostics"].as_array().unwrap().len(), count);
        assert_eq!(edited, analyze(&app, Some(true), false));
        assert_eq!(edited, analyze(&app, Some(false), false));
        let manifest = storage(&app).read_manifest().unwrap().unwrap();
        let key = syntax_key(&app, "client.pyi");
        assert_eq!(key.key, stub.canonicalize_utf8().unwrap().as_str());
        assert_eq!(manifest.entries[&key], sha256_hex(source.as_bytes()));
    }
    fs::rename(stub, root.join("types/other.pyi")).unwrap();
    let renamed = analyze(&app, Some(true), false);
    assert_eq!(renamed, analyze(&app, Some(false), false));
    assert_eq!(renamed["diagnostics"], serde_json::json!([]));
}

#[test]
fn discovery_snapshot_drives_parser_and_semantics_even_if_file_changes() {
    use strato_core::{
        discovery::discover_project, parser::parse_project_with_cache, semantics::analyze_semantics,
    };
    let (_temp, root) = project();
    let manifest = discover_project(&root, &AnalysisOptions::defaults()).unwrap();
    write(&root.join("main.py"), "pass\n");
    let parsed = parse_project_with_cache(&manifest).unwrap();
    let path = &manifest.files[0].path;
    assert_eq!(parsed.syntax_by_path[path].functions[0].name, "handler");
    let semantics = analyze_semantics(&parsed).unwrap();
    assert!(
        semantics.calls_by_path[path]
            .iter()
            .any(|call| call.expression == "time.sleep(1)")
    );
    // The next run sees the subsequent edit and cannot reuse old syntax.
    assert_eq!(
        analyze(&root, Some(true), false)["diagnostics"],
        serde_json::json!([])
    );
}

#[test]
fn missing_hash_never_authorizes_a_cache_entry() {
    use strato_core::{discovery::discover_project, parser::parse_project_with_cache};
    let (_temp, root) = project();
    let mut manifest = discover_project(&root, &AnalysisOptions::defaults()).unwrap();
    manifest.files[0].content_hash.clear();
    let parsed = parse_project_with_cache(&manifest).unwrap();
    assert_eq!(parsed.syntax_by_path.len(), 1);
    let key = StorageKey::new(CacheArtifactKind::Syntax, manifest.files[0].path.as_str());
    assert!(storage(&root).read(&key).unwrap().is_none());
    assert!(
        storage(&root)
            .read_manifest()
            .unwrap()
            .unwrap()
            .entries
            .is_empty()
    );
}

#[test]
fn parallel_file_queries_preserve_paths_and_warning_order() {
    let (_temp, root) = project();
    write(
        &root.join("main.py"),
        "import time\ndef run(): time.sleep(1)\n",
    );
    for index in 0..36 {
        write(
            &root.join(format!("consumer_{index}.py")),
            &format!("import missing_{index}\nfrom main import run\nasync def f(): run()\n"),
        );
    }
    let report = analyze(&root, Some(true), false);
    assert_eq!(report["diagnostics"].as_array().unwrap().len(), 36);
    assert_eq!(report["warnings"].as_array().unwrap().len(), 36);
    let cache = storage(&root);
    let manifest = cache.read_manifest().unwrap().unwrap();
    assert_eq!(manifest.entries.len(), 37);
    for key in manifest.entries.keys() {
        assert!(cache.read(key).unwrap().is_some(), "missing {key:?}");
    }
    assert_eq!(report, analyze(&root, Some(true), false));
    assert_eq!(report, analyze(&root, Some(false), false));
}
