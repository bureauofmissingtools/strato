//! A run-local view of the check. Only terminal clients need every candidate's callers.

use serde::{Deserialize, Serialize};
use strato_core::{
    AnalysisOutput,
    impact::Projections,
    propagator::SourceContext,
    reporter::{ConfidenceLevel, Diagnostic, ReportChainLink, ReportLocation},
};

use super::{
    impact::entries,
    summary::{Candidate, Summary, role},
    text::count,
};

#[derive(Debug, Default, Serialize, Deserialize)]
pub(crate) struct Review {
    pub root: std::path::PathBuf,
    pub exit_code: i32,
    pub files: usize,
    pub paths: usize,
    pub sites: usize,
    pub warnings: usize,
    pub unresolved: usize,
    pub coverage: Vec<String>,
    pub findings: Vec<Finding>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub(crate) struct Finding {
    pub name: String,
    pub category: String,
    pub sites: usize,
    pub paths: Vec<Path>,
    pub rationale: String,
    pub guidance: String,
    pub projection: Option<String>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub(crate) struct Path {
    pub role: String,
    pub chain: Vec<String>,
    pub code: String,
    pub confidence: String,
    pub primary: String,
    pub boundary: String,
    pub terminal: String,
    pub help: String,
}

impl Review {
    pub(crate) fn new(analysis: &AnalysisOutput, projections: &Projections) -> Self {
        let diagnostics = analysis
            .individual_paths
            .as_deref()
            .unwrap_or(&analysis.report.diagnostics);
        let summary = Summary::for_review(diagnostics);
        let mut ranked = summary.ranked(projections);
        let app_only = summary.origins.contains_key(&SourceContext::Application);
        if app_only {
            // Keep the CLI shortlist first, then expose test and example findings.
            ranked.extend(
                summary
                    .candidates
                    .iter()
                    .filter(|c| c.application_paths == 0),
            );
        }
        Self {
            exit_code: analysis.exit_code,
            root: analysis.project_root.as_std_path().to_owned(),
            files: analysis.source_files,
            paths: summary.paths,
            sites: summary.sites,
            warnings: analysis.report.warnings.len(),
            unresolved: analysis.unresolved_calls,
            coverage: coverage(analysis),
            findings: ranked
                .into_iter()
                .map(|c| Finding::new(c, projections, app_only))
                .collect(),
        }
    }
}

impl Finding {
    fn new(c: &Candidate<'_>, projections: &Projections, app_only: bool) -> Self {
        let projection = projections.get(c.owner).map(|p| {
            let scope = if app_only {
                "application"
            } else {
                "test and example"
            };
            format!(
                "Offloading {} could clear {} of {} and remove {} in {scope} code.",
                clean(&p.location),
                p.cleared,
                entries(p.affected),
                count(p.removed, "finding")
            )
        });
        // The top-ranked path can occur late in source order. Preserve that
        // order for all other callers, even when they share a blocking site.
        let others = c
            .members
            .iter()
            .copied()
            .filter(|d| !std::ptr::eq(*d, c.diagnostic));
        Self {
            name: clean(c.function),
            category: c
                .categories
                .iter()
                .map(|v| v.as_str())
                .collect::<Vec<_>>()
                .join(" + "),

            sites: c.sites,
            paths: std::iter::once(c.diagnostic)
                .chain(others)
                .map(Path::from)
                .collect(),
            rationale: c.rationale.into(),
            guidance: clean(c.guidance),
            projection,
        }
    }
}

impl From<&Diagnostic> for Path {
    fn from(d: &Diagnostic) -> Self {
        let confidence = match d.confidence.level {
            ConfidenceLevel::High => "High",
            ConfidenceLevel::Conditional => "Conditional",
        };
        Self {
            role: role(d.context).into(),
            chain: d.chain.iter().map(frame).collect(),
            code: d.code.as_str().into(),
            confidence: format!("{confidence} · {}", d.confidence.reason),
            primary: location(&d.primary_location),
            boundary: location(&d.intervention_location),
            terminal: location(&d.terminal_location),
            help: clean(&d.help),
        }
    }
}

fn frame(link: &ReportChainLink) -> String {
    match (&link.file, link.line) {
        (Some(file), Some(row)) => format!("{}  {}:{row}", clean(&link.function), clean(file)),
        _ => clean(&link.function),
    }
}

fn location(site: &ReportLocation) -> String {
    format!("{}:{}:{}", clean(&site.file), site.line, site.column)
}

// A file name or project-defined help string can contain terminal escapes,
// line breaks or invisible changes of writing direction.
pub(crate) fn clean(value: &str) -> String {
    value.replace(unsafe_char, "\u{fffd}")
}

pub(crate) fn scrollback(text: &str) -> String {
    text.replace(|c| c != '\n' && c != '\t' && unsafe_char(c), "\u{fffd}")
}

fn unsafe_char(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

fn coverage(analysis: &AnalysisOutput) -> Vec<String> {
    let c = &analysis.coverage;
    let mut lines = vec![format!(
        "Python {} · {} of {} analyzed · {} selected",
        clean(&c.python_version),
        c.analyzed_files.len(),
        count(c.source_files, "source file"),
        c.selected_files.len()
    )];
    if !c.policy_failures.is_empty() {
        lines.push(format!(
            "Check failed on {}",
            c.policy_failures.join(", ").replace('_', " ")
        ));
    }
    if c.waived > 0 || c.baselined > 0 {
        lines.push(format!("{} waived · {} in baseline", c.waived, c.baselined));
    }
    lines.push(format!(
        "{} · {} · {} with missing imports",
        count(c.warning_count, "warning"),
        count(c.unresolved_calls, "unresolved call"),
        count(c.unresolved_imports.len(), "file")
    ));
    lines.extend(
        crate::coverage::gap_advice(c, c.unresolved_calls > 0)
            .into_iter()
            .map(String::from),
    );
    for warning in &analysis.report.warnings {
        let message = clean(&warning.message);
        lines.push(match &warning.file {
            Some(file) => format!("{} · {message}", clean(file)),
            None => message,
        });
    }
    for (file, sites) in &c.unresolved_sites {
        for site in sites {
            let operation = site.implicit_operation.as_deref().unwrap_or("call");
            lines.push(format!(
                "{}:{}:{} · unresolved {}",
                clean(file),
                site.position.line,
                site.position.column,
                clean(operation)
            ));
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::{AnalysisOutput, Projections, Review, clean};
    use crate::output::text::candidates;
    use strato_core::{AnalysisOptions, impact::check_with_impact, propagator::SourceContext};

    fn scan(relative: &str) -> (AnalysisOutput, Projections) {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join(relative);
        let options = AnalysisOptions {
            strict: true,
            no_cache: true,
            ..AnalysisOptions::defaults()
        };
        check_with_impact(&[path], &options, candidates).unwrap()
    }

    #[test]
    fn projected_ranking_keeps_the_other_caller() {
        let (analysis, projections) = scan("docs/book/examples/impact");
        let review = Review::new(&analysis, &projections);
        assert_eq!(review.exit_code, analysis.exit_code);
        assert_eq!(
            (review.paths, review.sites, review.findings.len()),
            (3, 2, 2)
        );
        let first = &review.findings[0];
        assert_eq!(first.name, "render_page");
        assert!(first.projection.as_ref().unwrap().contains("clear 1 of 2"));
        assert_eq!(first.paths.len(), 2);
        assert!(first.paths[0].chain[0].starts_with("dashboard"));
        assert!(first.paths[1].chain[0].starts_with("preview"));
        assert_eq!(first.paths[0].terminal, first.paths[1].terminal);
        assert_ne!(first.paths[0].boundary, first.paths[1].boundary);
    }

    #[test]
    fn application_path_is_first_and_test_only_groups_remain_visible() {
        let (mut analysis, _) = scan("docs/book/examples/impact");
        analysis.report.diagnostics[0].context.source = SourceContext::Test;
        analysis.report.diagnostics[2].context.source = SourceContext::Example;
        let review = Review::new(&analysis, &Projections::new());
        assert_eq!(review.findings.len(), 2);
        assert!(review.findings[0].paths[0].chain[0].starts_with("preview"));
        assert!(review.findings[0].paths[1].chain[0].starts_with("dashboard"));
        assert_eq!(review.findings[0].paths[1].role, "test");
        assert_eq!(review.findings[1].paths[0].role, "example");
    }

    #[test]
    fn property_keeps_three_distinct_source_locations() {
        let (analysis, projections) = scan("tests/fixtures/a16_intermediate_property");
        let review = Review::new(&analysis, &projections);
        let path = &review.findings[0].paths[0];
        assert_eq!(path.code, "STRATO003");
        assert_eq!(path.boundary, "main.py:16:5");
        assert_eq!(path.primary, "main.py:12:20");
        assert_eq!(path.terminal, "main.py:9:12");
    }

    #[test]
    fn no_findings_can_still_mean_a_coverage_failure() {
        let (analysis, projections) = scan("tests/fixtures/a51_unresolved_import_precision");
        let review = Review::new(&analysis, &projections);
        assert_eq!((review.exit_code, review.warnings, review.paths), (1, 1, 0));
        let lines = review.coverage.join("\n");
        assert!(lines.contains("analysis warnings"));
        assert!(lines.contains("does_not_exist"));
        assert!(lines.contains("environment"));

        let (analysis, projections) = scan("tests/fixtures/a56_implicit_unknown");
        let review = Review::new(&analysis, &projections);
        assert_eq!(review.unresolved, 1);
        assert!(
            review
                .coverage
                .join("\n")
                .contains("main.py:9:11 · unresolved __str__")
        );
    }

    #[test]
    fn untrusted_display_values_cannot_control_the_terminal_or_forge_lines() {
        assert_eq!(super::scrollback("a\n\tb\x1b[2J"), "a\n\tb�[2J");
        assert_eq!(clean("λ\u{1b}[2J\r\n\u{202e}\u{9b}"), "λ�[2J����");
    }
}
