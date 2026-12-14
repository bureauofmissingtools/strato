//! Apply selection and waivers per intervention, before presentation grouping.
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Write,
    path::Path,
};

use serde::{Deserialize, Serialize};
use time::{Date, OffsetDateTime, format_description::well_known::Iso8601};

use crate::{
    AnalysisError, AnalysisOptions,
    discovery::DiscoverError,
    parser::ParsedProject,
    reporter::{Diagnostic, ErrorCode, relative_path},
    types::{AnalysisWarning, FileManifest},
};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Baseline {
    version: u8,
    findings: BTreeMap<String, Entry>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    file: String,
    line: usize,
    code: String,
    target: String,
}

fn config_error(message: String) -> AnalysisError {
    DiscoverError::Config { message }.into()
}

fn read_baseline(path: &Path) -> Result<Baseline, AnalysisError> {
    let invalid =
        |message: &str| config_error(format!("Invalid baseline '{}': {message}", path.display()));
    let data = fs::read(path).map_err(|e| invalid(&e.to_string()))?;
    let baseline: Baseline = serde_json::from_slice(&data).map_err(|e| invalid(&e.to_string()))?;
    if baseline.version != 1
        || baseline
            .findings
            .keys()
            .any(|s| s.len() != 64 || !s.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return Err(invalid("expected version 1 and SHA-256 fingerprints"));
    }
    Ok(baseline)
}

#[derive(Default)]
pub(crate) struct Filter {
    waivers: BTreeMap<String, BTreeSet<(usize, ErrorCode)>>,
    baseline: BTreeSet<String>,
    capture: Option<BTreeMap<String, Entry>>,
    pub(crate) waived: usize,
    pub(crate) baselined: usize,
}

impl Filter {
    pub(crate) fn new(
        manifest: &FileManifest,
        parsed: &ParsedProject,
        options: &AnalysisOptions,
        warnings: &mut Vec<AnalysisWarning>,
    ) -> Result<Self, AnalysisError> {
        let config = &manifest.config;
        let mut filter = Self::default();
        if options.write_baseline.is_some() {
            filter.capture = Some(BTreeMap::new());
        } else if let Some(path) = options.baseline.as_deref().or_else(|| {
            config
                .baseline
                .as_deref()
                .map(camino::Utf8Path::as_std_path)
        }) {
            filter.baseline = read_baseline(path)?.findings.into_keys().collect();
        }
        let today = OffsetDateTime::now_utc().date();
        for (file, info) in manifest.files.iter().zip(parsed.facade.files()) {
            debug_assert_eq!(file.path.as_std_path(), info.path());
            if !(file.source.contains("noqa") || file.source.contains("strato:")) {
                continue;
            }
            // Never interpret a string literal or docstring as an inline waiver.
            let comments = match parsed.facade.comments_in_file(info.id()) {
                Ok(comments) => comments,
                Err(error) => {
                    warnings.push(AnalysisWarning::Adapter {
                        path: Some(file.path.clone()),
                        error: error.to_string(),
                    });
                    continue;
                }
            };
            let mut previous = 0;
            let mut line = 1;
            for site in comments {
                let offset = site.start as usize;
                line += file.source[previous..offset].matches('\n').count();
                previous = offset;
                let comment = &file.source[offset..site.end as usize];
                match waiver(comment, today) {
                    Ok(codes) if !codes.is_empty() => {
                        let name = relative_path(&file.path, &config.root);
                        filter
                            .waivers
                            .entry(name)
                            .or_default()
                            .extend(codes.into_iter().map(|code| (line, code)));
                    }
                    Err(message) => warnings.push(AnalysisWarning::Configuration {
                        path: Some(file.path.clone()),
                        message: format!("Line {line}: {message}"),
                    }),
                    _ => {}
                }
            }
        }
        Ok(filter)
    }

    pub(crate) fn active(&self) -> bool {
        self.capture.is_some() || !self.waivers.is_empty() || !self.baseline.is_empty()
    }

    pub(crate) fn include(&mut self, hit: &Diagnostic) -> bool {
        let site = &hit.intervention_location;
        if [site, &hit.terminal_location].iter().any(|location| {
            self.waivers
                .get(&location.file)
                .is_some_and(|set| set.contains(&(location.line, hit.code)))
        }) {
            self.waived += 1;
            return false;
        }
        if self.baseline.contains(&hit.fingerprint) {
            self.baselined += 1;
            return false;
        }
        if let Some(findings) = self.capture.as_mut() {
            findings.insert(
                hit.fingerprint.clone(),
                Entry {
                    file: site.file.clone(),
                    line: site.line,
                    code: hit.code.as_str().to_owned(),
                    target: hit
                        .chain
                        .last()
                        .map_or_else(String::new, |l| l.function.clone()),
                },
            );
        }
        true
    }

    pub(crate) fn save(&mut self, path: &Path) -> Result<(), AnalysisError> {
        let Some(findings) = self.capture.take() else {
            return Ok(());
        };
        let baseline = Baseline {
            version: 1,
            findings,
        };
        // Refuse to overwrite arbitrary files. A refresh can replace only a
        // previously valid Strato baseline, and publishes a complete file.
        let exists = path.try_exists()?;
        if exists {
            read_baseline(path)?;
        }
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let mut file = tempfile::NamedTempFile::new_in(parent)?;
        serde_json::to_writer_pretty(file.as_file_mut(), &baseline)
            .map_err(std::io::Error::other)?;
        writeln!(file)?;
        if exists {
            file.persist(path)
        } else {
            file.persist_noclobber(path)
        }
        .map_err(|e| e.error)?;
        Ok(())
    }
}

impl ErrorCode {
    /// Stable identifier for configuration, inline waivers and reports.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Strato001 => "STRATO001",
            Self::Strato002 => "STRATO002",
            Self::Strato003 => "STRATO003",
            Self::Strato004 => "STRATO004",
        }
    }
}

fn waiver(comment: &str, today: Date) -> Result<Vec<ErrorCode>, &'static str> {
    let content = comment.trim_start_matches('#').trim_start();
    let (codes, suffix) = if let Some(body) = content.strip_prefix("strato: ignore[") {
        body.split_once(']')
            .ok_or("Invalid Strato waiver, expected closing bracket")?
    } else if let Some(body) = content.strip_prefix("noqa:") {
        body.split_once(" expires=")
            .map_or((body, ""), |(codes, _)| (codes, &body[codes.len()..]))
    } else {
        return Ok(vec![]);
    };
    let mut result = Vec::new();
    for item in codes.split([',', ' ', '\t']).filter(|s| !s.is_empty()) {
        if item.starts_with('#') || item == "--" {
            break;
        }
        match item {
            "STRATO001" => result.push(ErrorCode::Strato001),
            "STRATO002" => result.push(ErrorCode::Strato002),
            "STRATO003" => result.push(ErrorCode::Strato003),
            "STRATO004" => result.push(ErrorCode::Strato004),
            _ if item.starts_with("STRATO") || content.starts_with("strato:") => {
                return Err("Invalid Strato waiver rule");
            }
            _ => {}
        }
    }
    if result.is_empty() {
        if content.starts_with("strato:") {
            return Err("Empty Strato waiver");
        }
        return Ok(result);
    }
    for token in suffix.split_whitespace() {
        if token == "--" || token.starts_with('#') {
            break;
        }
        let date = token
            .strip_prefix("expires=")
            .ok_or("Expected expires=YYYY-MM-DD or -- reason")?;
        let expiry = Date::parse(date, &Iso8601::DATE)
            .map_err(|_| "Invalid Strato waiver expiry, expected YYYY-MM-DD")?;
        if expiry < today {
            return Err("Expired Strato waiver");
        }
    }
    Ok(result)
}
