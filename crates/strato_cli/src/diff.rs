//! Compare expanded check reports. An intervention fingerprint is shared by
//! all async callers that reach the same async boundary and terminal.
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Write},
    num::NonZeroUsize,
    path::Path,
};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use strato_core::{STRATO_VERSION, ScanMetadata, reporter::REPORT_VERSION};

use crate::{args::ImpactFormat, output::text::count};

pub(crate) fn run(
    base: &Path,
    head: &Path,
    format: ImpactFormat,
    fail_on_coverage_loss: bool,
) -> i32 {
    let (base, head) = match read(base).and_then(|a| read(head).map(|b| (a, b))) {
        Ok(pair) => pair,
        Err(error) => {
            eprintln!("strato diff: {error}");
            eprintln!(
                "Generate both reports with 'strato check . --all-paths --output json' without suppressions."
            );
            return 2;
        }
    };
    if let Err(error) = base.compatible(&head) {
        eprintln!(
            "strato diff: incompatible reports ({error}). Rerun both scans with matching settings."
        );
        return 2;
    }
    let diff = compare(&base, &head, fail_on_coverage_loss);
    crate::write_output(diff.exit_code, |out| match format {
        ImpactFormat::Json => {
            serde_json::to_writer_pretty(&mut *out, &diff)?;
            writeln!(out)
        }
        ImpactFormat::Text => diff.render(out),
    })
}

fn read(path: &Path) -> Result<Check, String> {
    let invalid = |message: &str| format!("{}: {message}", path.display());
    let bytes = fs::read(path).map_err(|e| invalid(&e.to_string()))?;
    let check: Check = serde_json::from_slice(&bytes).map_err(|e| invalid(&e.to_string()))?;
    check.validate().map_err(invalid)?;
    Ok(check)
}

// Deserialize only the analysis fields we compare. Presentation (severity,
// strategy, primary location, help text) is independent of exposure identity.
#[derive(Deserialize)]
struct Check {
    version: String,
    scan: ScanMetadata,
    diagnostics: Vec<Diagnostic>,
    coverage: Coverage,
    warnings: Vec<Warning>,
    exit_code: i32,
}

#[derive(Deserialize)]
struct Coverage {
    python_version: String,
    source_roots: Vec<String>,
    #[serde(default)]
    property_dispatch: Vec<Value>,
    #[serde(default)]
    library_overrides: BTreeMap<String, Value>,
    source_files: usize,
    selected_files: BTreeSet<String>,
    analyzed_files: BTreeSet<String>,
    failed_files: BTreeSet<String>,
    stub_files: BTreeSet<String>,
    unresolved_calls: usize,
    unresolved_sites: BTreeMap<String, Vec<serde::de::IgnoredAny>>,
    unresolved_imports: BTreeMap<String, BTreeSet<String>>,
    omitted_local_files: BTreeMap<String, BTreeSet<String>>,
    warning_count: usize,
    waived: usize,
    baselined: usize,
    findings: usize,
    policy_failures: Vec<String>,
}

#[derive(Deserialize, Eq, PartialEq, Ord, PartialOrd)]
struct Warning {
    file: Option<String>,
    kind: String,
    message: String,
}

#[derive(Deserialize, Serialize, Eq, PartialEq, Ord, PartialOrd)]
struct Location {
    file: String,
    line: NonZeroUsize,
    column: NonZeroUsize,
}

#[derive(Deserialize)]
struct Diagnostic {
    fingerprint: String,
    terminal_fingerprint: String,
    intervention_location: Location,
    terminal_location: Location,
    chain: Vec<Link>,
    additional_paths: Option<NonZeroUsize>,
}

#[derive(Deserialize, Serialize, Eq, PartialEq, Ord, PartialOrd)]
struct Link {
    function: String,
    file: Option<String>,
    line: Option<NonZeroUsize>,
    is_async: bool,
    is_first_party: bool,
}

fn valid_fingerprint(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

impl Check {
    fn validate(&self) -> Result<(), &'static str> {
        let c = &self.coverage;
        if self.version != REPORT_VERSION || self.scan.strato_version != STRATO_VERSION {
            return Err("unsupported check schema or Strato version");
        }
        if !self.scan.all_paths
            || self
                .diagnostics
                .iter()
                .any(|d| d.additional_paths.is_some())
        {
            return Err("grouped report requires --all-paths");
        }
        if !self.scan.full_project || c.selected_files.len() != c.source_files {
            return Err("requires a full project scan");
        }
        if self.scan.baseline || c.waived != 0 || c.baselined != 0 {
            return Err("baseline or inline waivers can hide exposures");
        }
        if !matches!(self.exit_code, 0 | 1) || c.analyzed_files.is_empty() {
            return Err("no usable analysis");
        }
        if self.exit_code != i32::from(!c.policy_failures.is_empty())
            || c.policy_failures.iter().any(|s| {
                !matches!(
                    s.as_str(),
                    "findings" | "analysis_warnings" | "unresolved_calls"
                )
            })
            || !valid_fingerprint(&self.scan.config_fingerprint)
            || c.python_version.is_empty()
            || c.source_roots.is_empty()
            || !c.analyzed_files.is_disjoint(&c.failed_files)
            || !c
                .analyzed_files
                .union(&c.failed_files)
                .eq(c.selected_files.iter())
            || c.findings != self.diagnostics.len()
            || c.warning_count != self.warnings.len()
        {
            return Err("inconsistent check report or coverage counts");
        }
        for d in &self.diagnostics {
            let [entry, .., _] = d.chain.as_slice() else {
                return Err("incomplete diagnostic chain");
            };
            let analyzed = |file: &String| c.analyzed_files.contains(file);
            if !entry.is_first_party
                || !entry.is_async
                || entry.line.is_none()
                || !entry.file.as_ref().is_some_and(analyzed)
                || !analyzed(&d.intervention_location.file)
                || !analyzed(&d.terminal_location.file)
                || d.chain.iter().any(|link| link.function.is_empty())
                || !valid_fingerprint(&d.fingerprint)
                || !valid_fingerprint(&d.terminal_fingerprint)
            {
                return Err("invalid async entry, location or fingerprint");
            }
        }
        Ok(())
    }

    fn compatible(&self, other: &Self) -> Result<(), &'static str> {
        let (a, b) = (&self.coverage, &other.coverage);
        if a.python_version != b.python_version {
            return Err("Python target");
        }
        if a.source_roots != b.source_roots {
            return Err("source roots");
        }
        if a.library_overrides != b.library_overrides {
            return Err("library overrides");
        }
        if self.scan.public_api != other.scan.public_api {
            return Err("public API entry policy");
        }
        if a.property_dispatch != b.property_dispatch
            || self.scan.config_fingerprint != other.scan.config_fingerprint
        {
            return Err("analysis configuration");
        }
        Ok(())
    }
}

#[derive(Serialize)]
struct Diff<'a> {
    version: &'static str,
    new_exposures: Vec<Exposure<'a>>,
    unchanged: usize,
    no_longer_observed: Vec<Exposure<'a>>,
    coverage_losses: Vec<Loss<'a>>,
    fail_on_coverage_loss: bool,
    exit_code: i32,
}

#[derive(Clone, Copy, Eq, PartialEq, Ord, PartialOrd, Serialize)]
enum Change {
    #[serde(rename = "new_entry")]
    Entry,
    #[serde(rename = "new_intervention")]
    Intervention,
    #[serde(rename = "new_terminal")]
    Terminal,
}

#[derive(Serialize)]
struct Exposure<'a> {
    entry: &'a Link,
    chain: &'a [Link],
    fingerprint: &'a str,
    intervention_location: &'a Location,
    terminal_fingerprint: &'a str,
    terminal_location: &'a Location,
    target: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    existing_terminal: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    change: Option<Change>,
}

impl<'a> From<&'a Diagnostic> for Exposure<'a> {
    fn from(d: &'a Diagnostic) -> Self {
        Self {
            entry: &d.chain[0],
            chain: &d.chain,
            fingerprint: &d.fingerprint,
            intervention_location: &d.intervention_location,
            terminal_fingerprint: &d.terminal_fingerprint,
            terminal_location: &d.terminal_location,
            target: &d.chain[d.chain.len() - 1].function,
            existing_terminal: None,
            change: None,
        }
    }
}

type Identity<'a> = ((&'a str, String, &'a str), usize);

fn exposures(check: &Check) -> BTreeMap<Identity<'_>, Exposure<'_>> {
    let mut rows = BTreeMap::new();
    let mut occurrences = BTreeMap::new();
    let mut diagnostics: Vec<_> = check.diagnostics.iter().collect();
    diagnostics.sort_by_key(|d| d.chain[0].line);
    for d in diagnostics {
        let entry = &d.chain[0];
        let file = entry.file.as_deref().expect("validated entry");
        // Nested definitions can contain byte offsets. As in the reporter,
        // identify repeated names in source order, never by their line number.
        let lexical = entry
            .function
            .split('.')
            .map(|part| part.split_once('@').map_or(part, |(name, _)| name))
            .collect::<Vec<_>>()
            .join(".");
        let identity = (file, lexical, d.fingerprint.as_str());
        let ordinal = occurrences.entry(identity.clone()).or_insert(0);
        rows.insert((identity, *ordinal), Exposure::from(d));
        *ordinal += 1;
    }
    rows
}

fn compare<'a>(base: &'a Check, head: &'a Check, fail_on_coverage_loss: bool) -> Diff<'a> {
    let mut previous = exposures(base);
    // Compare against all base paths, including those matched to another
    // caller earlier in this loop. One boundary can have many callers.
    let interventions = base
        .diagnostics
        .iter()
        .map(|d| d.fingerprint.as_str())
        .collect::<BTreeSet<_>>();
    let terminals = base
        .diagnostics
        .iter()
        .map(|d| d.terminal_fingerprint.as_str())
        .collect::<BTreeSet<_>>();
    let mut new_exposures = Vec::new();
    for (key, mut row) in exposures(head) {
        if previous.remove(&key).is_none() {
            let change = if !terminals.contains(row.terminal_fingerprint) {
                Change::Terminal
            } else if interventions.contains(row.fingerprint) {
                Change::Entry
            } else {
                Change::Intervention
            };
            row.existing_terminal = Some(change != Change::Terminal);
            row.change = Some(change);
            new_exposures.push(row);
        }
    }
    let coverage_losses = losses(base, head);
    let fail = !new_exposures.is_empty() || (fail_on_coverage_loss && !coverage_losses.is_empty());
    Diff {
        version: "1.0",
        unchanged: head.diagnostics.len() - new_exposures.len(),
        exit_code: i32::from(fail),
        new_exposures,
        no_longer_observed: previous.into_values().collect(),
        coverage_losses,
        fail_on_coverage_loss,
    }
}

#[derive(Serialize, Eq, PartialEq, Ord, PartialOrd)]
struct Loss<'a> {
    kind: &'static str,
    file: Option<&'a str>,
    detail: String,
}

fn losses<'a>(base: &'a Check, head: &'a Check) -> Vec<Loss<'a>> {
    let (a, b) = (&base.coverage, &head.coverage);
    let mut result = Vec::new();
    let mut add = |kind, file, detail| result.push(Loss { kind, file, detail });
    for file in a.analyzed_files.difference(&b.analyzed_files) {
        if !b.failed_files.contains(file) {
            add(
                "missing_source",
                Some(file.as_str()),
                "no longer analyzed".into(),
            );
        }
    }
    for file in b.failed_files.difference(&a.failed_files) {
        add(
            "failed_source",
            Some(file.as_str()),
            "analysis failed".into(),
        );
    }
    for file in a.stub_files.difference(&b.stub_files) {
        add(
            "missing_stub",
            Some(file.as_str()),
            "stub no longer present".into(),
        );
    }
    for (kind, before, after) in [
        (
            "unresolved_import",
            &a.unresolved_imports,
            &b.unresolved_imports,
        ),
        (
            "omitted_local_file",
            &a.omitted_local_files,
            &b.omitted_local_files,
        ),
    ] {
        for (file, names) in after {
            for name in names {
                if !before.get(file).is_some_and(|prior| prior.contains(name)) {
                    add(kind, Some(file.as_str()), name.clone());
                }
            }
        }
    }
    let mut increase = 0;
    for (file, sites) in &b.unresolved_sites {
        let delta = sites
            .len()
            .saturating_sub(a.unresolved_sites.get(file).map_or(0, Vec::len));
        if delta != 0 {
            increase += delta;
            add(
                "unresolved_calls",
                Some(file.as_str()),
                count(delta, "additional unresolved call"),
            );
        }
    }
    let remaining = b
        .unresolved_calls
        .saturating_sub(a.unresolved_calls)
        .saturating_sub(increase);
    if remaining != 0 {
        add(
            "unresolved_calls",
            None,
            count(remaining, "additional unresolved call"),
        );
    }
    let warnings = base.warnings.iter().collect::<BTreeSet<_>>();
    for w in &head.warnings {
        if !matches!(w.kind.as_str(), "import" | "library_override") && !warnings.contains(w) {
            add("warning", w.file.as_deref(), w.message.clone());
        }
    }
    result.sort();
    result
}

impl Diff<'_> {
    fn render(&self, out: &mut impl Write) -> io::Result<()> {
        writeln!(
            out,
            "{}, {} unchanged, {} no longer observed",
            count(self.new_exposures.len(), "new exposure"),
            self.unchanged,
            self.no_longer_observed.len()
        )?;
        // Only collapse the text view. Preserve all locations and paths in
        // JSON, and keep distinct kinds of change visible at the same site.
        let mut groups = BTreeMap::new();
        for row in &self.new_exposures {
            let key = (
                row.entry,
                row.terminal_location,
                row.terminal_fingerprint,
                row.change.expect("classified addition"),
            );
            let (sample, paths) = groups.entry(key).or_insert((row, 0));
            *paths += 1;
            if (row.chain.len(), row.intervention_location)
                < (sample.chain.len(), sample.intervention_location)
            {
                *sample = row;
            }
        }
        for ((entry, terminal, _, change), (row, paths)) in groups {
            let site = row.intervention_location;
            let status = match change {
                Change::Entry => "new caller at an existing boundary, existing blocking site",
                Change::Intervention => "new async boundary, existing blocking site",
                Change::Terminal => "new blocking site",
            };
            writeln!(
                out,
                "  + {}:{}  {} -> {} ({status} {}:{}:{})",
                entry.file.as_deref().expect("validated entry"),
                entry.line.expect("validated entry"),
                entry.function,
                row.target,
                terminal.file,
                terminal.line,
                terminal.column
            )?;
            let chain = row
                .chain
                .iter()
                .map(|link| link.function.as_str())
                .collect::<Vec<_>>();
            writeln!(out, "    {} · {}", count(paths, "path"), chain.join(" -> "))?;
            writeln!(
                out,
                "    Async boundary at {}:{}:{}",
                site.file, site.line, site.column
            )?;
        }
        if !self.coverage_losses.is_empty() {
            let status = if self.fail_on_coverage_loss {
                " (failed policy)"
            } else {
                ""
            };
            writeln!(out, "\nCoverage losses{status}")?;
            for loss in &self.coverage_losses {
                writeln!(
                    out,
                    "  {}  {}  {}",
                    loss.kind,
                    loss.file.unwrap_or("project"),
                    loss.detail
                )?;
            }
        }
        Ok(())
    }
}
