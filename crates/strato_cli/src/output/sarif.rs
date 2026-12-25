//! SARIF v2.1.0. Only one converted result is materialized at a time.

use serde::{Serialize, Serializer};
use serde_json::{Value, json};
use std::fmt::Write as _;
use std::io::{self, Write};
use strato_core::{
    AnalysisOutput,
    reporter::{Diagnostic, ReportChainLink, ReportWarning},
};

#[derive(Serialize)]
struct Log<'a> {
    #[serde(rename = "$schema")]
    schema: &'static str,
    version: &'static str,
    runs: [Run<'a>; 1],
}

#[derive(Serialize)]
struct Run<'a> {
    tool: Value,
    #[serde(rename = "columnKind")]
    column_kind: &'static str,
    invocations: [Value; 1],
    results: Results<'a>,
}

struct Results<'a>(&'a [Diagnostic], &'a str);

impl Serialize for Results<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.0.iter().map(|d| result(self.1, d)))
    }
}

pub(crate) fn render(out: &mut impl Write, analysis: &AnalysisOutput) -> io::Result<()> {
    let report = &analysis.report;
    let root = analysis.project_root.as_std_path();
    let cwd = std::env::current_dir()?.canonicalize()?;
    let base = strato_core::discovery::project_ancestors(&analysis.project_root)
        .find(|p| p.join(".git").exists())
        .map_or(cwd.as_path(), AsRef::as_ref);
    let prefix = root
        .strip_prefix(base)
        .unwrap_or_else(|_| std::path::Path::new(""))
        .to_string_lossy()
        .replace('\\', "/");
    let log = Log {
        schema: "https://raw.githubusercontent.com/oasis-tcs/sarif-spec/main/sarif-2.1/schema/sarif-schema-2.1.0.json",
        version: "2.1.0",
        runs: [Run {
            tool: json!({"driver": {
                "name": "strato",
                "version": env!("CARGO_PKG_VERSION"),
                "informationUri": env!("CARGO_PKG_REPOSITORY"),
                "rules": rules(),
            }}),
            column_kind: "unicodeCodePoints",
            invocations: [json!({
                "executionSuccessful": analysis.exit_code != 3,
                "exitCode": analysis.exit_code,
                "properties":{"coverage":analysis.coverage,"projectDirectory":prefix},
                "toolExecutionNotifications": report.warnings.iter().map(|w|notification(&prefix,w)).collect::<Vec<_>>(),
            })],
            results: Results(&report.diagnostics, &prefix),
        }],
    };
    serde_json::to_writer_pretty(&mut *out, &log)?;
    writeln!(out)
}

fn notification(prefix: &str, warning: &ReportWarning) -> Value {
    let mut value = json!({"level":"warning","properties":{"kind":warning.kind}, "message":{"text":warning.message}});
    if let Some(file) = &warning.file {
        value["locations"] = json!([{
            "physicalLocation": { "artifactLocation": { "uri": artifact_uri(prefix,file) } }
        }]);
    }
    value
}

fn artifact_uri(prefix: &str, file: &str) -> String {
    let mut parts = Vec::new();
    for part in prefix.split('/').chain(file.split('/')) {
        match part {
            "" | "." => (),
            ".." if parts.last().is_some_and(|p| *p != "..") => {
                parts.pop();
            }
            _ => parts.push(part),
        }
    }
    let file = parts.join("/");
    let mut uri = String::new();
    for byte in file.bytes() {
        if byte.is_ascii_alphanumeric() || b"/-._~".contains(&byte) {
            uri.push(char::from(byte));
        } else {
            let _ = write!(&mut uri, "%{byte:02X}");
        }
    }
    uri
}

fn rules() -> Vec<Value> {
    vec![
        rule(
            "STRATO001",
            "DirectBlockingInAsync",
            "Direct blocking call in async function",
        ),
        rule(
            "STRATO002",
            "TransitiveBlockingInAsync",
            "Transitive blocking call reachable from async context",
        ),
        rule(
            "STRATO003",
            "BlockingPropertyInAsync",
            "Blocking @property getter accessed in async context",
        ),
        rule(
            "STRATO004",
            "BlockingDunderInAsync",
            "Blocking dunder invocation in async context",
        ),
    ]
}

fn rule(id: &str, name: &str, description: &str) -> Value {
    json!({
        "id": id,
        "name": name,
        "shortDescription": { "text": description }
    })
}

fn physical(prefix: &str, file: &str, line: usize, column: Option<usize>) -> Value {
    let mut region = json!({"startLine": line});
    if let Some(column) = column {
        region["startColumn"] = json!(column);
    }
    json!({"artifactLocation": {"uri": artifact_uri(prefix,file)}, "region": region})
}

fn result(prefix: &str, diagnostic: &Diagnostic) -> Value {
    let primary = &diagnostic.primary_location;
    let mut location = physical(prefix, &primary.file, primary.line, Some(primary.column));
    if let Some(line) = primary.end_line {
        location["region"]["endLine"] = json!(line);
    }
    if let Some(column) = primary.end_column {
        location["region"]["endColumn"] = json!(column);
    }
    let mut value = json!({
        "ruleId": diagnostic.code,
        "partialFingerprints": {
            "stratoIntervention/v1":diagnostic.fingerprint,
            "stratoTerminal/v1":diagnostic.terminal_fingerprint,
        },
        "level": diagnostic.severity,
        "message": { "text": format!("{}. {}", diagnostic.message, diagnostic.help) },
        "locations": [{"physicalLocation": location}],
        "codeFlows": [{"threadFlows": [{
            "locations": diagnostic.chain.iter().map(|link|thread_flow_location(prefix,link)).collect::<Vec<_>>()
        }]}],
    });
    value["properties"] = json!({"context":diagnostic.context, "category":diagnostic.category, "confidence":diagnostic.confidence});
    if let Some(additional) = diagnostic.additional_paths {
        value["properties"]["additionalPaths"] = json!(additional);
    }
    if !diagnostic.related_locations.is_empty() {
        value["relatedLocations"] = Value::Array(
            diagnostic
                .related_locations
                .iter()
                .enumerate()
                .map(|(index, site)| {
                    json!({
                        "id": index + 1,
                        "message": {"text": site.message},
                        "physicalLocation": physical(prefix,&site.file, site.line, Some(site.column))
                    })
                })
                .collect(),
        );
    }
    value
}

fn thread_flow_location(prefix: &str, link: &ReportChainLink) -> Value {
    let mut location = json!({"message": {"text": link.function}});
    if let (Some(file), Some(line)) = (&link.file, link.line) {
        location["physicalLocation"] = physical(prefix, file, line, None);
    }
    json!({"location": location})
}
