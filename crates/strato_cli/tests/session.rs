//! The CLI must report exactly the same output on both execution paths.
#![cfg(target_os = "linux")]

use std::{fs, process::Command};

#[test]
fn repeated_checks_observe_edits_configuration_and_errors() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let source = root.join("example.py");
    let config = root.join("pyproject.toml");
    let check = |format: &str, no_cache: bool| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_strato"));
        cmd.current_dir(root)
            .args(["check", ".", "--output", format]);
        if no_cache {
            cmd.arg("--no-cache");
        }
        cmd.output().unwrap()
    };
    let compare = |format: &str, status: i32| {
        let actual = check(format, false);
        assert_eq!(actual.status.code(), Some(status), "{actual:?}");
        assert_eq!(actual, check(format, true));
    };
    let fill = "#".repeat(256 * 1024);
    fs::write(
        &source,
        format!("{fill}\nimport time\nasync def handler(): time.sleep(1)\n"),
    )
    .unwrap();
    compare("json", 1);
    compare("json", 1);
    compare("text", 1);
    fs::write(&source, format!("{fill}\nasync def handler(): pass\n")).unwrap();
    compare("json", 0);
    compare("text", 0);
    fs::write(&config, "[tool.strato]\ncache_enabled=false\n").unwrap();
    compare("json", 0);
    fs::write(&config, "[tool.strato]\ncache_enabled=0\n").unwrap();
    compare("json", 2);
    assert!(!root.join(".strato_cache").exists());
}
