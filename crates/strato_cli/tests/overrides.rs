//! End-to-end tests use isolated installed metadata and never execute a package.
use serde_json::{Value, json};
use std::{fs, path::Path, process::Command};
use tempfile::{TempDir, tempdir};

fn project(text: &str) -> TempDir {
    let root = tempdir().unwrap();
    fs::write(root.path().join("pyproject.toml"), "[tool.strato]\n").unwrap();
    fs::write(root.path().join("app.py"), text).unwrap();
    fs::create_dir(root.path().join("site-packages")).unwrap();
    root
}

fn install(dir: &Path, name: &str, version: &str) {
    let meta = dir.join(format!("{name}-{version}.dist-info"));
    fs::create_dir_all(&meta).unwrap();
    fs::write(meta.join("METADATA"), format!("Metadata-Version: 2.1\r\nName: {name}\r\nVersion: {version}\r\n\r\nVersion: ignored\r\n")).unwrap();
}

fn run(root: &TempDir, args: &[&str], code: i32) -> String {
    let result = Command::new(env!("CARGO_BIN_EXE_strato"))
        .current_dir(root.path())
        .env_remove("VIRTUAL_ENV")
        .env_remove("CONDA_PREFIX")
        .args(args)
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(code), "{args:?}: {result:?}");
    String::from_utf8(result.stdout).unwrap()
}

fn scan(root: &TempDir, flags: &[&str], code: i32) -> Value {
    let mut args = vec![
        "check",
        "--cache",
        "--site-packages",
        "site-packages",
        "--output",
        "json",
    ];
    args.extend_from_slice(flags);
    serde_json::from_str(&run(root, &args, code)).unwrap()
}

const SOURCE: &str = r"
from aiohttp import CookieJar
from aiohttp.cookiejar import CookieJar as Private
import asyncio
def write():
    jar = CookieJar()
    jar.save('path')
async def run():
    write()
    Private().load('path')
    await asyncio.to_thread(write)
";

#[test]
fn matches_exact_releases_and_rechecks_metadata_on_warm_runs() {
    let root = project(SOURCE);
    let dir = root.path().join("site-packages");
    install(&dir, "untracked", "1.2");
    let before = scan(&root, &[], 0);
    assert!(before["coverage"]["library_overrides"].is_null());
    install(&dir, "AioHTTP", "3.14.5");
    let active = scan(&root, &[], 1);
    assert_eq!(active["coverage"]["findings"], 2);
    assert_eq!(
        active["coverage"]["library_overrides"]["aiohttp"]["status"],
        "matched"
    );
    assert_eq!(scan(&root, &["--impact"], 0)["summary"]["findings"], 2);
    assert_eq!(active, scan(&root, &[], 1));
    fs::remove_dir_all(dir.join("AioHTTP-3.14.5.dist-info")).unwrap();
    install(&dir, "aiohttp", "3.14.5+patched");
    let after = scan(&root, &[], 0);
    assert_eq!(
        after["coverage"]["library_overrides"]["aiohttp"]["status"],
        "unsupported"
    );
    assert_eq!(after["diagnostics"], json!([]));
}

#[test]
fn unsupported_installs_are_soft_in_all_reports_even_under_strict() {
    let root = project("async def run(): pass\n");
    let dir = root.path().join("site-packages");
    install(&dir, "aiohttp", "99.1rc1");
    install(&dir, "requests", "9.9");
    for cmd in [&["check"][..], &["check", "--impact"]] {
        let mut args = cmd.to_vec();
        args.extend([
            "--strict",
            "--python-version",
            "3.12",
            "--site-packages",
            "site-packages",
        ]);
        let text = run(&root, &args, 0);
        assert!(text.contains("aiohttp 99.1rc1"));
        assert!(text.contains("uvx strato@latest overrides aiohttp 99.1rc1 --python-version 3.12"));
        assert!(text.contains("pip install --upgrade strato"));
        args.extend(["--output", "json"]);
        let json: Value = serde_json::from_str(&run(&root, &args, 0)).unwrap();
        assert_eq!(json["warnings"][0]["kind"], "library_override");
        assert_eq!(json["coverage"]["warning_count"], 1);
        assert_eq!(json["coverage"]["policy_failures"], json!([]));
    }
    let sarif: Value = serde_json::from_str(&run(
        &root,
        &[
            "check",
            "--site-packages",
            "site-packages",
            "--output",
            "sarif",
        ],
        0,
    ))
    .unwrap();
    let invocation = &sarif["runs"][0]["invocations"][0];
    assert_eq!(
        invocation["toolExecutionNotifications"][0]["properties"]["kind"],
        "library_override"
    );
    assert_eq!(invocation["executionSuccessful"], true);
    fs::write(root.path().join("bad.py"), "def (\n").unwrap();
    run(
        &root,
        &[
            "check",
            "--fail-on-warning",
            "--site-packages",
            "site-packages",
        ],
        1,
    );
}

#[test]
fn inconsistent_and_multiple_versions_cannot_supply_facts() {
    let root = project(SOURCE);
    let dir = root.path().join("site-packages");
    install(&dir, "aiohttp", "3.14.5");
    let other = root.path().join("deps");
    install(&other, "aiohttp", "3.14.6");
    let inspect = |a, b| -> Value {
        serde_json::from_str(&run(
            &root,
            &[
                "check",
                "--site-packages",
                a,
                "--site-packages",
                b,
                "--output",
                "json",
            ],
            0,
        ))
        .unwrap()
    };
    let a = inspect("deps", "site-packages");
    assert_eq!(a, inspect("site-packages", "deps"));
    let decision = &a["coverage"]["library_overrides"]["aiohttp"];
    assert_eq!(decision["versions"], json!(["3.14.5", "3.14.6"]));
    assert_eq!(decision["status"], "ambiguous");
    fs::write(
        other.join("aiohttp-3.14.6.dist-info/METADATA"),
        "Name: aiohttp\nVersion: 3.14.5\n",
    )
    .unwrap();
    assert_eq!(
        inspect("deps", "site-packages")["coverage"]["library_overrides"]["aiohttp"]["status"],
        "invalid_metadata"
    );
    run(&root, &["check", "--site-packages", "missing"], 2);
}

#[test]
fn local_policy_and_first_party_implementations_take_priority() {
    let root = project(SOURCE);
    install(&root.path().join("site-packages"), "aiohttp", "3.14.5");
    fs::write(
        root.path().join("pyproject.toml"),
        r#"
[tool.strato.blocking]
remove=["aiohttp.CookieJar.save"]
add=[{name="aiohttp.CookieJar.load", category="other", help="Project-specific action"}]
"#,
    )
    .unwrap();
    let policy = scan(&root, &[], 1);
    assert_eq!(policy["coverage"]["findings"], 1);
    assert!(
        policy["diagnostics"][0]["help"]
            .as_str()
            .unwrap()
            .contains("Project-specific action")
    );
    fs::write(root.path().join("pyproject.toml"), "[tool.strato]").unwrap();
    fs::write(
        root.path().join("aiohttp.py"),
        "class CookieJar:\n    def save(self,path): pass\n",
    )
    .unwrap();
    fs::write(
        root.path().join("app.py"),
        "from aiohttp import CookieJar\nasync def app(): CookieJar().save('path')\n",
    )
    .unwrap();
    scan(&root, &[], 0);
}

#[test]
fn bundled_catalog_and_runtime_share_a_revision_and_keep_base_rules() {
    let root = project(
        "import httpx\nasync def go():\n    httpx.get('https://example.org')\n    httpx.NetRCAuth()\n",
    );
    let dir = root.path().join("site-packages");
    install(&dir, "httpx", "0.28.1");
    let all: Value = serde_json::from_str(&run(&root, &["overrides"], 0)).unwrap();
    let info: Value =
        serde_json::from_str(&run(&root, &["overrides", "HTTPX", "0.28.1"], 0)).unwrap();
    let matched = scan(&root, &[], 1);
    assert_eq!(matched["coverage"]["findings"], 2);
    assert_eq!(info["supported"], true);
    assert_eq!(all["revision"], info["revision"]);
    assert_eq!(
        all["revision"],
        matched["coverage"]["library_overrides"]["httpx"]["revision"]
    );
    fs::remove_dir_all(dir.join("httpx-0.28.1.dist-info")).unwrap();
    install(&dir, "httpx", "0.28.2");
    assert_eq!(scan(&root, &[], 1)["coverage"]["findings"], 1);
    run(&root, &["overrides", "httpx", "oops"], 2);
}

#[test]
fn conditional_profiles_are_explicit_and_version_locked() {
    let root = project("pass\n");
    let args = [
        "overrides",
        "aiohttp",
        "3.14.5",
        "--profile",
        "file-payload",
    ];
    let snippet = run(&root, &args, 0);
    assert!(snippet.contains("[[tool.strato.property-dispatch]]"));
    assert!(snippet.starts_with("# Use only"));
    let mut args = args;
    args[2] = "3.14.5+patched";
    assert_eq!(run(&root, &args, 2), "");
}

#[test]
fn library_context_managers_are_selected_by_qualified_class_name() {
    let root = project(
        "from httpx._client import Client as Web\nfrom other import Client\nasync def run():\n    with Web() as client: client.get('url')\n    with Client() as unrelated: unrelated.get('url')\n",
    );
    let result = scan(&root, &[], 1);
    assert_eq!(result["coverage"]["findings"], 1);
    assert_eq!(result["diagnostics"][0]["primary_location"]["line"], 4);
}
