//! Compare full Git snapshots before applying any check suppressions.
mod git;
mod github;

use crate::{args::DiffFormat, output::text::count};
use git::{Changes, Snapshots};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{self, Write},
    path::Path,
};
use strato_core::{
    AnalysisOptions, ConfigSource, ScanMetadata,
    coverage::{CallOrigin as Origin, Coverage, Position},
    reporter::{ReportChainLink as Link, ReportLocation as Location, ReportWarning, WarningKind},
    types::OutputFormat,
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

pub(crate) fn run(
    revision: Option<&str>,
    staged: bool,
    format: DiffFormat,
    fail_on_loss: bool,
) -> i32 {
    execute(revision, staged, format, fail_on_loss).unwrap_or_else(|error| {
        for line in error.to_string().lines() {
            eprintln!("strato diff: {line}");
        }
        2
    })
}

fn execute(
    revision: Option<&str>,
    staged: bool,
    format: DiffFormat,
    fail_on_loss: bool,
) -> Result<i32> {
    let snapshots = Snapshots::new(revision, staged)?;
    let base = scan(&snapshots.base).map_err(|e| format!("base: {e}"))?;
    let head = scan(&snapshots.head).map_err(|e| format!("head: {e}"))?;
    base.compatible(&head)
        .map_err(|e| format!("incompatible snapshots ({e}). Use matching analysis settings."))?;
    let diff = compare(
        &base,
        &head,
        fail_on_loss || head.fail_on_loss || base.fail_on_loss,
        &snapshots,
    )?;
    Ok(crate::write_output(diff.exit_code, |out| match format {
        DiffFormat::Json => {
            serde_json::to_writer_pretty(&mut *out, &diff)?;
            writeln!(out)
        }
        DiffFormat::Text => diff.render(out),
        DiffFormat::Github => github::render(&diff, out),
    }))
}

// Keep only comparison evidence when dropping each run's analysis.
struct Check {
    scan: ScanMetadata,
    coverage: Coverage,
    warnings: Vec<ReportWarning>,
    diagnostics: Vec<Diagnostic>,
    fail_on_loss: bool,
}

struct Diagnostic {
    fingerprint: String,
    terminal_fingerprint: String,
    intervention_location: Location,
    terminal_location: Location,
    chain: Vec<Link>,
    call_sites: Vec<Location>,
    help: String,
    code: &'static str,
}

fn scan(root: &Path) -> Result<Check> {
    let config = root.join("pyproject.toml");
    let options = AnalysisOptions {
        comparison: true,
        no_cache: true,
        output_format: Some(OutputFormat::Json),
        config: if config.exists() {
            git::validate_config(&config)?;
            ConfigSource::Path(config)
        } else {
            ConfigSource::BuiltInDefaults
        },
        ..AnalysisOptions::defaults()
    };
    let (settings, run) = strato_core::diagnose_paths(&[root], &options)?;
    if !run.scan.full_project || run.coverage.analyzed_files.is_empty() {
        return Err("no usable analysis. Run from a project root with Python sources.".into());
    }
    let mut diagnostics = Vec::new();
    for d in run.report.diagnostics {
        if d.chain.len() < 2 || d.chain[0].file.is_none() || d.chain[0].line.is_none() {
            return Err("incomplete diagnostic chain".into());
        }
        diagnostics.push(Diagnostic {
            fingerprint: d.fingerprint,
            terminal_fingerprint: d.terminal_fingerprint,
            intervention_location: d.intervention_location,
            terminal_location: d.terminal_location,
            chain: d.chain,
            call_sites: d.call_sites,
            help: d.help,
            code: d.code.as_str(),
        });
    }
    Ok(Check {
        scan: run.scan,
        coverage: run.coverage,
        warnings: run.report.warnings,
        diagnostics,
        fail_on_loss: settings.diff_fail_on_coverage_loss,
    })
}

impl Check {
    fn compatible(&self, other: &Self) -> std::result::Result<(), &'static str> {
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
    groups: Vec<Group<'a>>,
    base: &'a str,
    head: &'a str,
    project: &'a str,
    reproduce: &'a str,
    analyzed_files: usize,
    regressions: usize,
    gated_exposures: usize,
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

#[derive(Clone, Copy, Eq, PartialEq, Ord, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
enum Attribution {
    NewExposure,
    BoundaryChanged,
    PossibleRefactor,
    NewlyResolved,
}

#[derive(Serialize)]
struct Group<'a> {
    owner: &'a Link,
    entries: BTreeSet<&'a Link>,
    interventions: BTreeSet<&'a Location>,
    terminals: BTreeSet<&'a Location>,
    targets: BTreeSet<&'a str>,
    paths: usize,
    change: Change,
    attribution: Attribution,
    gated: bool,
    chain: &'a [Link],
    #[serde(skip)]
    sample: &'a Location,
    #[serde(skip)]
    sample_terminal: &'a Location,
    location: &'a Location,
    changed_line: bool,
    code: &'static str,
    help: &'a str,
}

#[derive(Serialize)]
struct Exposure<'a> {
    #[serde(skip)]
    diagnostic: &'a Diagnostic,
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
    #[serde(skip_serializing_if = "Option::is_none")]
    attribution: Option<Attribution>,
    #[serde(skip_serializing_if = "Option::is_none")]
    previous_location: Option<&'a Location>,
    #[serde(skip_serializing_if = "Option::is_none")]
    gated: Option<bool>,
}

impl<'a> From<&'a Diagnostic> for Exposure<'a> {
    fn from(d: &'a Diagnostic) -> Self {
        Self {
            diagnostic: d,
            entry: &d.chain[0],
            chain: &d.chain,
            fingerprint: &d.fingerprint,
            intervention_location: &d.intervention_location,
            terminal_fingerprint: &d.terminal_fingerprint,
            terminal_location: &d.terminal_location,
            target: &d.chain[d.chain.len() - 1].function,
            existing_terminal: None,
            change: None,
            attribution: None,
            previous_location: None,
            gated: None,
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

fn groups<'a>(rows: &[Exposure<'a>], changes: &mut Changes<'_>) -> Result<Vec<Group<'a>>> {
    let mut groups = BTreeMap::new();
    for row in rows {
        let change = row.change.expect("classified addition");
        let attribution = row.attribution.expect("attributed addition");
        // Use the same transition as the reporter's async boundary. Multiple
        // public callers and argument slots can expose a single feature.
        let owner = row
            .chain
            .windows(2)
            .find(|pair| pair[0].is_async && !pair[1].is_async)
            .map_or(row.entry, |pair| &pair[0]);
        let mut location = row.intervention_location;
        let mut changed_line = false;
        for site in &row.diagnostic.call_sites {
            if changes.contains(&site.file, site.line)? {
                location = site;
                changed_line = true;
                break;
            }
        }
        let group = groups
            .entry((owner, change, attribution))
            .or_insert_with(|| Group {
                owner,
                location,
                changed_line,
                code: row.diagnostic.code,
                help: &row.diagnostic.help,
                change,
                attribution,
                paths: 0,
                entries: BTreeSet::new(),
                interventions: BTreeSet::new(),
                terminals: BTreeSet::new(),
                targets: BTreeSet::new(),
                chain: row.chain,
                sample: row.intervention_location,
                sample_terminal: row.terminal_location,
                gated: row.gated.expect("classified addition"),
            });
        group.entries.insert(row.entry);
        group.interventions.insert(row.intervention_location);
        group.terminals.insert(row.terminal_location);
        group.targets.insert(row.target);
        group.paths += 1;
        if (!changed_line, row.chain.len(), row.intervention_location)
            < (!group.changed_line, group.chain.len(), group.sample)
        {
            group.location = location;
            group.changed_line = changed_line;
            group.code = row.diagnostic.code;
            group.help = &row.diagnostic.help;
            group.chain = row.chain;
            group.sample = row.intervention_location;
            group.sample_terminal = row.terminal_location;
        }
    }
    let mut result = groups.into_values().collect::<Vec<_>>();
    result.sort_by_key(|group| !group.gated);
    Ok(result)
}

// Use only direct, uniquely named async calls as evidence of improved
// resolution. A newly introduced caller of a shared helper is still new.
fn resolution_candidates(c: &Coverage) -> BTreeSet<(&str, &str)> {
    let mut result = BTreeSet::new();
    for (file, origins) in &c.call_origins {
        let Some(sites) = c.unresolved_sites.get(file) else {
            continue;
        };
        let unresolved = sites
            .iter()
            .map(|site| &site.position)
            .collect::<BTreeSet<_>>();
        for origin in origins {
            if origin.expression.is_none()
                && unresolved.contains(&origin.position)
                && let Some(key) = origin.callee.as_deref()
            {
                result.insert((file.as_str(), key));
            }
        }
    }
    result
}

fn origin<'a>(coverage: &'a Coverage, site: &Location) -> Option<&'a Origin> {
    let sites = coverage.call_origins.get(&site.file)?;
    let pos = Position {
        line: site.line,
        column: site.column,
    };
    let i = sites.binary_search_by(|s| s.position.cmp(&pos)).ok()?;
    sites.get(i)
}

// Match only additions and removals left over after exact matches. Pairing
// requires a unique candidate on *both* sides, within the same entry.
#[derive(Ord, PartialOrd, Eq, PartialEq)]
enum PairKey<'a> {
    Terminal(&'a str),
    Expression(&'a str, &'a str),
}

fn attribute<'a>(
    base: &'a Check,
    head: &'a Check,
    removed: &[Exposure<'a>],
    added: &mut [Exposure<'a>],
) -> usize {
    let unknown = resolution_candidates(&base.coverage);
    let keys = |row: &Exposure<'a>, coverage: &'a Coverage| {
        let entry = (row.entry.file.as_deref(), row.entry.function.as_str());
        let terminal = PairKey::Terminal(row.terminal_fingerprint);
        let expression = origin(coverage, row.terminal_location)
            .and_then(|o| o.expression.as_deref())
            .map(|hash| PairKey::Expression(row.target, hash));
        [Some(terminal), expression]
            .into_iter()
            .flatten()
            .map(move |key| (entry, key))
    };
    let mut candidates = BTreeMap::new();
    for row in removed {
        for key in keys(row, &base.coverage) {
            candidates
                .entry(key)
                .and_modify(|v| *v = None)
                .or_insert(Some(row.intervention_location));
        }
    }
    let mut counts = BTreeMap::new();
    for row in added.iter() {
        for key in keys(row, &head.coverage) {
            *counts.entry(key).or_insert(0) += 1;
        }
    }
    let mut gated = 0;
    for row in added {
        let mut reason = Attribution::NewExposure;
        for key in keys(row, &head.coverage) {
            if counts[&key] == 1
                && let Some(Some(old)) = candidates.get(&key)
            {
                reason = match key.1 {
                    PairKey::Terminal(_) => Attribution::BoundaryChanged,
                    PairKey::Expression(_, _) => Attribution::PossibleRefactor,
                };
                row.previous_location = Some(old);
                break;
            }
        }
        if reason == Attribution::NewExposure
            && row.chain.len() == 2
            && let Some(callee) =
                origin(&head.coverage, row.terminal_location).and_then(|o| o.callee.as_deref())
            && unknown.contains(&(row.terminal_location.file.as_str(), callee))
        {
            reason = Attribution::NewlyResolved;
        }
        let fail = reason == Attribution::NewExposure;
        row.attribution = Some(reason);
        row.gated = Some(fail);
        gated += usize::from(fail);
    }
    gated
}

fn compare<'a>(
    base: &'a Check,
    head: &'a Check,
    fail_on_coverage_loss: bool,
    snapshots: &'a Snapshots,
) -> Result<Diff<'a>> {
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
    let no_longer_observed = previous.into_values().collect::<Vec<_>>();
    let gated_exposures = attribute(base, head, &no_longer_observed, &mut new_exposures);
    let fail = gated_exposures != 0 || (fail_on_coverage_loss && !coverage_losses.is_empty());
    let groups = groups(&new_exposures, &mut Changes::new(snapshots))?;
    Ok(Diff {
        version: "2.0",
        base: &snapshots.from,
        head: &snapshots.to,
        project: &snapshots.prefix,
        reproduce: &snapshots.replay,
        analyzed_files: head.coverage.analyzed_files.len(),
        regressions: groups.iter().filter(|g| g.gated).count(),
        unchanged: head.diagnostics.len() - new_exposures.len(),
        exit_code: i32::from(fail),
        groups,
        gated_exposures,
        new_exposures,
        no_longer_observed,
        coverage_losses,
        fail_on_coverage_loss,
    })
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
        if !matches!(w.kind, WarningKind::Import | WarningKind::LibraryOverride)
            && !warnings.contains(w)
        {
            add("warning", w.file.as_deref(), w.message.clone());
        }
    }
    result.sort();
    result
}

impl Attribution {
    fn label(self) -> &'static str {
        match self {
            Attribution::NewExposure => "new exposure",
            Attribution::BoundaryChanged => "same caller and blocking site, boundary changed",
            Attribution::PossibleRefactor => "possible refactor, matching call expression",
            Attribution::NewlyResolved => "newly resolved, same callee previously unresolved",
        }
    }
}

impl Diff<'_> {
    fn render(&self, out: &mut impl Write) -> io::Result<()> {
        writeln!(
            out,
            "Comparing {} → {}    {} analyzed",
            &self.base[..10],
            self.head
                .get(..10)
                .filter(|_| self.head.len() >= 40)
                .unwrap_or(self.head),
            count(self.analyzed_files, "file")
        )?;
        writeln!(
            out,
            "{}, {} advisory, {} unchanged, {} no longer observed",
            count(self.regressions, "regression"),
            self.groups.len() - self.regressions,
            self.unchanged,
            self.no_longer_observed.len()
        )?;
        for group in &self.groups {
            let entry = &group.chain[0];
            let site = group.sample;
            let terminal = group.sample_terminal;
            let status = match group.change {
                Change::Entry => "new caller at an existing boundary, existing blocking site",
                Change::Intervention => "new async boundary, existing blocking site",
                Change::Terminal => "new blocking site",
            };
            let target = &group.chain.last().expect("validated chain").function;
            writeln!(
                out,
                "\n{}:{}:{}  {}  {} -> {} ({status} {}:{}:{})",
                group.location.file,
                group.location.line,
                group.location.column,
                group.code,
                entry.function,
                target,
                terminal.file,
                terminal.line,
                terminal.column
            )?;
            let cause = group.attribution.label();
            if !group.changed_line {
                writeln!(
                    out,
                    "    Showing the async boundary. No changed call on this path."
                )?;
            }
            writeln!(
                out,
                "    {} · {cause}{} · {}, {}, {}",
                group.owner.function,
                if group.gated { "" } else { " (advisory)" },
                count(group.entries.len(), "caller"),
                count(group.interventions.len(), "boundary call"),
                count(group.terminals.len(), "site")
            )?;
            if group.targets.len() > 1 {
                writeln!(
                    out,
                    "    Operations: {}",
                    group.targets.iter().copied().collect::<Vec<_>>().join(", ")
                )?;
            }
            let chain = group
                .chain
                .iter()
                .map(|link| link.function.as_str())
                .collect::<Vec<_>>();
            writeln!(
                out,
                "    {} · {}",
                count(group.paths, "path"),
                chain.join(" -> ")
            )?;
            writeln!(
                out,
                "    Async boundary at {}:{}:{}",
                site.file, site.line, site.column
            )?;
            writeln!(out, "    {}", group.help)?;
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
