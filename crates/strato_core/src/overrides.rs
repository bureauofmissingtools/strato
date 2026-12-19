//! Bundled third-party behavior. Only reviewed, unambiguous versions can
//! change the database. A project policy is always applied last.
pub(crate) mod installed;

use crate::{
    AnalysisOptions, STRATO_VERSION,
    discovery::{DiscoverError, dotted_name},
    types::{AnalysisWarning, BlockingCategory, BlockingDatabase, BlockingEntry, FileManifest},
};
use pep440_rs::Version;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::LazyLock,
};
use strato_ty_adapter::facade::StratoTyFacade;

const FILES: &[(&str, &str)] = include!(concat!(env!("OUT_DIR"), "/catalog.rs"));

static CATALOG: LazyLock<BTreeMap<&str, Library>> = LazyLock::new(|| {
    let mut modules = BTreeSet::new();
    FILES
        .iter()
        .map(|&(name, text)| {
            let library: Library =
                toml::from_str(text).unwrap_or_else(|e| panic!("{name}.toml: {e}"));
            assert_eq!(normalize(name), name);
            assert!(
                !name.is_empty()
                    && name
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'),
                "invalid distribution: {name}"
            );
            assert!(
                modules.insert(library.module.clone()),
                "duplicate import root in {name}"
            );
            library
                .validate()
                .unwrap_or_else(|e| panic!("{name}.toml: {e}"));
            (name, library)
        })
        .collect()
});

static REVISION: LazyLock<String> = LazyLock::new(|| {
    let mut content = String::new();
    for (name, text) in FILES {
        content.push_str(name);
        content.push('\0');
        content.push_str(&text.replace("\r\n", "\n"));
        content.push('\0');
    }
    strato_cache::sha256_hex(content.as_bytes())[..16].to_owned()
});

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Library {
    module: String,
    #[serde(default)]
    base: Rules,
    #[serde(default)]
    release: Vec<Release>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Release {
    versions: Vec<Version>,
    #[serde(default)]
    python: Vec<String>,
    #[serde(default)]
    platforms: Vec<String>,
    evidence: String,
    #[serde(default)]
    profiles: BTreeMap<String, String>,
    rules: Rules,
}

impl Release {
    fn supports_target(&self, python: &str, platform: &str) -> bool {
        (self.python.is_empty() || self.python.iter().any(|v| v == python))
            && (self.platforms.is_empty() || self.platforms.iter().any(|v| v == platform))
    }
}

#[derive(Deserialize, Serialize, Default)]
#[serde(default, deny_unknown_fields)]
struct Rules {
    #[serde(skip_serializing_if = "Option::is_none")]
    self_returning_context_managers: Option<Vec<String>>,
    blocking: Vec<Family>,
    aliases: BTreeMap<String, String>,
    remove: Vec<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Family {
    owner: String,
    members: Vec<String>,
    category: BlockingCategory,
    help: String,
}

pub(crate) fn normalize(name: &str) -> String {
    name.split(['-', '.', '_'])
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-")
        .to_ascii_lowercase()
}

impl Rules {
    fn entries(&self) -> impl Iterator<Item = BlockingEntry> {
        self.blocking.iter().flat_map(|family| {
            family.members.iter().map(|member| BlockingEntry {
                name: format!("{}.{member}", family.owner),
                help: family.help.clone(),
                category: family.category,
            })
        })
    }

    fn validate(&self, module: &str, base: &BTreeSet<String>) -> Result<(), &'static str> {
        let valid = |s: &str| dotted_name(s) && s.split('.').next() == Some(module);
        if self
            .aliases
            .iter()
            .any(|(a, b)| !valid(a) || !valid(b) || a == b)
            || self.blocking.iter().any(|f| {
                !valid(&f.owner)
                    || f.members.is_empty()
                    || f.help.trim().is_empty()
                    || f.members.iter().any(|m| m.contains('.') || !dotted_name(m))
            })
        {
            return Err("invalid or out-of-module callable or alias");
        }
        if let Some(classes) = &self.self_returning_context_managers
            && (classes
                .iter()
                .any(|name| !valid(name) || !name.contains('.'))
                || classes.iter().collect::<BTreeSet<_>>().len() != classes.len())
        {
            return Err("invalid self-returning context manager");
        }
        let mut seen = BTreeSet::new();
        if self
            .remove
            .iter()
            .any(|n| !base.contains(n) || !seen.insert(n.clone()))
            || self.entries().any(|entry| !seen.insert(entry.name))
        {
            return Err("duplicate rule or unknown removal");
        }
        Ok(())
    }

    fn apply(&self, db: &mut BlockingDatabase) {
        for name in &self.remove {
            db.entries.remove(name);
        }
        for entry in self.entries() {
            db.entries.insert(entry.name.clone(), entry);
        }
        db.aliases.extend(self.aliases.clone());
    }
}

fn overlaps<T: Eq>(a: &[T], b: &[T]) -> bool {
    a.is_empty() || b.is_empty() || a.iter().any(|v| b.contains(v))
}

fn only<'a>(table: &'a toml::Table, key: &str) -> Result<&'a toml::Value, &'static str> {
    table
        .get(key)
        .filter(|_| table.len() == 1)
        .ok_or("expected only tool.strato.property-dispatch")
}

impl Library {
    fn validate(&self) -> Result<(), &'static str> {
        if self.module.contains('.') || !dotted_name(&self.module) {
            return Err("invalid module");
        }
        self.base.validate(&self.module, &BTreeSet::new())?;
        let names = self.base.entries().map(|e| e.name).collect::<BTreeSet<_>>();
        for (i, r) in self.release.iter().enumerate() {
            if r.versions.is_empty()
                || r.evidence.trim().is_empty()
                || r.versions.iter().collect::<BTreeSet<_>>().len() != r.versions.len()
                || r.python
                    .iter()
                    .any(|p| crate::validate_python_version(p).is_err())
                || r.platforms.iter().any(|p| {
                    !matches!(p.as_str(), "linux" | "darwin" | "win32" | "ios" | "android")
                })
            {
                return Err("invalid selectors or missing evidence");
            }
            if self.release[..i].iter().any(|other| {
                overlaps(&r.versions, &other.versions)
                    && overlaps(&r.python, &other.python)
                    && overlaps(&r.platforms, &other.platforms)
            }) {
                return Err("overlapping release selectors");
            }
            r.rules.validate(&self.module, &names)?;
            for (name, snippet) in &r.profiles {
                if name.is_empty() || name != &normalize(name) || !snippet.starts_with("# ") {
                    return Err("a named profile needs a comment explaining its preconditions");
                }
                let config: toml::Table =
                    toml::from_str(snippet).map_err(|_| "invalid profile TOML")?;
                let rules = only(&config, "tool")?
                    .as_table()
                    .ok_or("invalid tool table")?;
                let rules = only(rules, "strato")?
                    .as_table()
                    .ok_or("invalid strato table")?;
                let rules = only(rules, "property-dispatch")?;
                let dispatch = crate::discovery::parse_dispatch(rules)
                    .map_err(|_| "invalid property dispatch profile")?;
                if dispatch.is_empty()
                    || dispatch.iter().any(|d| {
                        [&d.caller, &d.declared, &d.implementation]
                            .iter()
                            .any(|n| n.split('.').next() != Some(&self.module))
                    })
                {
                    return Err("empty or out-of-module profile");
                }
            }
        }
        Ok(())
    }

    fn find(&self, version: &Version, python: &str, platform: &str) -> Option<&Release> {
        self.release
            .iter()
            .find(|r| r.versions.contains(version) && r.supports_target(python, platform))
    }
}

pub(crate) fn configure_base_context_managers(facade: &mut StratoTyFacade) {
    for library in CATALOG.values() {
        if let Some(names) = &library.base.self_returning_context_managers {
            facade.set_context_managers(&library.module, names);
        }
    }
}

pub(crate) fn apply_base(db: &mut BlockingDatabase) {
    for library in CATALOG.values() {
        library.base.apply(db);
    }
}

pub(crate) fn known_entry(name: &str) -> bool {
    CATALOG
        .values()
        .flat_map(|lib| &lib.release)
        .any(|r| r.rules.entries().any(|e| e.name == name))
}

/// Return the reviewable catalog, or check a particular version with the
/// same selectors as an analysis. No Python environment or network required.
pub fn inspect(
    name: Option<&str>,
    version: Option<&str>,
    python: &str,
) -> Result<serde_json::Value, DiscoverError> {
    use serde_json::json;
    crate::validate_python_version(python)?;
    let mut output = json!({"strato":STRATO_VERSION, "revision":*REVISION});
    let Some(name) = name else {
        output["libraries"] = json!(*CATALOG);
        return Ok(output);
    };
    let name = normalize(name);
    let library = CATALOG
        .get(name.as_str())
        .ok_or_else(|| DiscoverError::Config {
            message: format!("Unknown distribution '{name}'"),
        })?;
    output["distribution"] = json!(name);
    if let Some(raw) = version {
        let version = raw.parse::<Version>().map_err(|_| DiscoverError::Config {
            message: format!("Invalid distribution version '{raw}'"),
        })?;
        let matched = library.find(&version, python, platform());
        output["version"] = json!(version);
        output["python"] = json!(python);
        output["platform"] = json!(platform());
        output["supported"] = json!(matched.is_some());
        output["release"] = json!(matched);
        output["base"] = json!(library.base);
    } else {
        output["library"] = json!(library);
    }
    Ok(output)
}

/// Runtime platform used by catalog selectors.
#[must_use]
pub fn platform() -> &'static str {
    match std::env::consts::OS {
        "windows" => "win32",
        "macos" => "darwin",
        os => os,
    }
}

/// Bundled releases reviewed for the host platform and target Python.
/// Libraries with only base rules need no installed metadata.
#[derive(Serialize)]
pub struct CatalogSummary {
    /// Identifier shared with the overrides command.
    pub revision: &'static str,
    /// Distributions that have no release-specific rules.
    pub base_only: BTreeSet<&'static str>,
    /// Distributions with release-specific rules and eligible versions.
    pub reviewed: BTreeMap<&'static str, BTreeSet<&'static Version>>,
}

/// Summarize available rules using the same selectors as an installed release.
#[must_use]
pub fn catalog_summary(python: &str) -> CatalogSummary {
    let mut summary = CatalogSummary {
        revision: &REVISION,
        base_only: BTreeSet::new(),
        reviewed: BTreeMap::new(),
    };
    for (&name, library) in CATALOG.iter() {
        if library.release.is_empty() {
            summary.base_only.insert(name);
        } else {
            let versions = library
                .release
                .iter()
                .filter(|release| release.supports_target(python, platform()))
                .flat_map(|release| &release.versions)
                .collect();
            summary.reviewed.insert(name, versions);
        }
    }
    summary
}

/// Details of the per-distribution decision in a coverage report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Selection {
    /// Content identifier, including on builds sharing a CLI version.
    pub revision: String,
    /// Normalized, installed versions in ascending order.
    pub versions: BTreeSet<Version>,
    /// Target platform used by this run.
    pub platform: &'static str,
    /// Whether a version-specific rule set was selected before project settings.
    pub status: Status,
}

/// Version-specific override selection outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// A unique release matched the environment.
    Matched,
    /// No rule set covers this version and environment.
    Unsupported,
    /// More than one version of the distribution was found.
    Ambiguous,
    /// At least one metadata record was unreadable or inconsistent.
    InvalidMetadata,
}

fn unsupported(name: &str, version: &Version, python: &str) -> String {
    format!(
        "No reviewed overrides for {name} {version} on Python {python} ({}). Check 'uvx strato@latest overrides {name} {version} --python-version {python}'. If supported is true, run 'python -m pip install --upgrade strato' or use 'uvx strato@latest check .'.",
        platform()
    )
}

pub(crate) fn select(
    facade: &mut StratoTyFacade,
    manifest: &mut FileManifest,
    options: &AnalysisOptions,
    warnings: &mut Vec<AnalysisWarning>,
    site_packages: &strato_ty_adapter::facade::FacadeResult<Vec<camino::Utf8PathBuf>>,
) -> Result<BTreeMap<String, Selection>, DiscoverError> {
    let mut found = BTreeMap::new();
    if options.site_packages.is_empty() {
        match site_packages {
            Ok(paths) => {
                for path in paths {
                    if let Err(err) = installed::scan(path.as_std_path(), &mut found) {
                        warnings.push(AnalysisWarning::LibraryOverride {
                            message: format!(
                                "Cannot inspect installed library versions ({})",
                                err.kind()
                            ),
                        });
                        return Ok(BTreeMap::new());
                    }
                }
            }
            Err(error) => {
                warnings.push(AnalysisWarning::Adapter {
                    path: None,
                    error: error.to_string(),
                });
                return Ok(BTreeMap::new());
            }
        }
    } else {
        for path in &options.site_packages {
            installed::scan(path, &mut found).map_err(|err| DiscoverError::Config {
                message: format!("Cannot read --site-packages '{}': {err}", path.display()),
            })?;
        }
    }
    let python = &manifest.config.python_version;
    let mut decisions = BTreeMap::new();
    for (name, installed) in found {
        let versions = installed.versions;
        let lib = &CATALOG[name.as_str()];
        let (status, warning) = if installed.invalid {
            (
                Status::InvalidMetadata,
                Some(format!(
                    "Invalid or conflicting {name} distribution metadata. Check the installation or select a clean directory with --site-packages."
                )),
            )
        } else if versions.len() > 1 {
            let list = versions
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", ");
            let mut reason = format!(
                "Found multiple {name} versions ({list}). Select one environment with --site-packages."
            );
            for version in &versions {
                if lib.find(version, python, platform()).is_none() {
                    reason.push(' ');
                    reason.push_str(&unsupported(&name, version, python));
                }
            }
            (Status::Ambiguous, Some(reason))
        } else {
            let version = versions.first().expect("one valid installed version");
            if let Some(release) = lib.find(version, python, platform()) {
                release.rules.apply(&mut manifest.blocking_database);
                if let Some(names) = &release.rules.self_returning_context_managers {
                    facade.set_context_managers(&lib.module, names);
                }
                (Status::Matched, None)
            } else {
                (
                    Status::Unsupported,
                    Some(unsupported(&name, version, python)),
                )
            }
        };
        if let Some(reason) = warning {
            warnings.push(AnalysisWarning::LibraryOverride {
                message: format!("Skipped version-specific library rules. {reason}"),
            });
        }
        decisions.insert(
            name,
            Selection {
                revision: REVISION.clone(),
                versions,
                platform: platform(),
                status,
            },
        );
    }
    if decisions.values().any(|d| d.status == Status::Matched) {
        crate::database::apply_config(&mut manifest.blocking_database, &manifest.config.blocking);
    }
    Ok(decisions)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"
module = "example"
[[base.blocking]]
owner = "example"
members = ["old"]
category = "network-io"
help = "Offload"
[[release]]
versions = ["2.0"]
python = ["3.10", "3.11"]
platforms = ["linux"]
evidence = "verified"
[release.rules]
remove = ["example.old"]
"#;

    #[test]
    fn version_python_and_platform_must_all_match() {
        let library: Library = toml::from_str(SAMPLE).unwrap();
        library.validate().unwrap();
        let v = "2.0.0".parse().unwrap();
        assert!(library.find(&v, "3.9", "linux").is_none());
        assert!(library.find(&v, "3.11", "win32").is_none());
        for raw in ["2.0a1", "2.0.post1", "1!2.0", "2.0+local", "2.0.dev1"] {
            assert!(
                library
                    .find(&raw.parse().unwrap(), "3.11", "linux")
                    .is_none()
            );
        }
        let mut db = BlockingDatabase::default();
        library.base.apply(&mut db);
        assert!(db.entries.contains_key("example.old"));
        library
            .find(&v, "3.11", "linux")
            .unwrap()
            .rules
            .apply(&mut db);
        assert!(!db.entries.contains_key("example.old"));
        assert_eq!(normalize("My.pkg__Here"), "my-pkg-here");
    }

    #[test]
    fn reject_ambiguous_malformed_or_out_of_scope_recipes() {
        assert!(toml::from_str::<Library>(&SAMPLE.replace("versions", "version")).is_err());
        let suffix = SAMPLE.split_once("[[release]]").unwrap().1;
        for bad in [
            format!("{SAMPLE}[[release]]{suffix}"),
            SAMPLE.replace("example.old", "example.typo"),
            SAMPLE.replace("owner = \"example\"", "owner = \"unrelated\""),
            SAMPLE.replace("verified", ""),
            SAMPLE.replace("3.11", "3.100"),
            SAMPLE.replace("linux", "nonexistent"),
        ] {
            assert!(toml::from_str::<Library>(&bad).unwrap().validate().is_err());
        }
        let distinct = format!("{SAMPLE}[[release]]{}", suffix.replace("linux", "win32"));
        toml::from_str::<Library>(&distinct)
            .unwrap()
            .validate()
            .unwrap();
        assert!(!CATALOG.is_empty());
    }
}
