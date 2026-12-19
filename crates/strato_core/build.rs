//! Include every catalog file in the binary, sorted independently of the filesystem.
use std::{env, fmt::Write, fs, path::PathBuf};

fn main() {
    println!("cargo:rerun-if-changed=library-overrides");
    let mut paths = fs::read_dir("library-overrides")
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "toml"))
        .collect::<Vec<_>>();
    paths.sort();
    assert!(!paths.is_empty(), "missing library override catalog");
    let mut output = String::from("&[\n");
    for path in paths {
        let name = path.file_stem().unwrap().to_str().unwrap();
        writeln!(output, "({name:?}, include_str!(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/library-overrides/\", {name:?}, \".toml\"))),").unwrap();
    }
    output.push(']');
    fs::write(
        PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("catalog.rs"),
        output,
    )
    .unwrap();
}
