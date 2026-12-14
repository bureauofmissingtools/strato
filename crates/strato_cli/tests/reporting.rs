//! End-to-end reporting contracts for text, SARIF, and JSON.
use serde_json::Value;
use std::{fs, process::Command};

fn run(source: &str, config: &str, format: &str, expected_exit: i32) -> String {
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("main.py"), source).unwrap();
    fs::write(root.path().join("pyproject.toml"), config).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_strato"))
        .current_dir(root.path())
        .args(["check", ".", "--output", format, "--no-cache"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(expected_exit), "{output:?}");
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn text_prints_the_chain_boundary_and_custom_help() {
    let source = "import time\nasync def handler(): helper()\ndef helper(): time.sleep(1)\n";
    let config = r#"[tool.strato.blocking]
add = [{name = "time.sleep", category = "sleep", help = "Use our scheduled timer"}]
"#;
    let text = run(source, config, "text", 1);
    assert!(text.contains("handler -> helper -> time.sleep"), "{text}");
    assert!(
        text.contains("main.py:2:22: async boundary: helper"),
        "{text}"
    );
    assert!(text.contains("Use our scheduled timer"), "{text}");
}

#[test]
fn syntax_warnings_are_visible_and_external_symbols_have_no_fake_locations() {
    let invalid = "def broken(:\n";
    let text = run(invalid, "", "text", 0);
    assert!(text.contains("Syntax error:"));
    assert!(!text.contains("No blocking issues found"));
    let sarif: Value = serde_json::from_str(&run(invalid, "", "sarif", 0)).unwrap();
    let notifications = &sarif["runs"][0]["invocations"][0]["toolExecutionNotifications"];
    assert_eq!(notifications[0]["level"], "warning");
    assert_eq!(
        notifications[0]["locations"][0]["physicalLocation"]["artifactLocation"]["uri"],
        "main.py"
    );
    let sarif: Value = serde_json::from_str(&run(
        "import time\nasync def handler(): time.sleep(1)\n",
        "",
        "sarif",
        1,
    ))
    .unwrap();
    let locations = &sarif["runs"][0]["results"][0]["codeFlows"][0]["threadFlows"][0]["locations"];
    assert_eq!(locations[1]["location"]["message"]["text"], "time.sleep");
    assert!(locations[1]["location"].get("physicalLocation").is_none());
}

#[test]
fn unicode_and_recursive_handlers_have_stable_diagnostics() {
    let source = "import time\nclass X:\n    @property\n    def data(self): time.sleep(1)\nasync def handler(数: X):\n    return 数.data\nasync def recursive(n: int):\n    time.sleep(1)\n    if n: await recursive(n - 1)\n";
    let json: Value = serde_json::from_str(&run(source, "", "json", 1)).unwrap();
    let diagnostics = json["diagnostics"].as_array().unwrap();
    assert_eq!(diagnostics.len(), 2, "{json}");
    assert_eq!(diagnostics[0]["code"], "STRATO003");
    assert_eq!(diagnostics[0]["primary_location"]["column"], 14);
    assert_eq!(diagnostics[1]["code"], "STRATO001");
    assert_eq!(diagnostics[1]["primary_location"]["line"], 8);
}
