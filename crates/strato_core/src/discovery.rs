//! Phase 1 discovery and configuration loading.

mod inventory;

use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::Path,
};

use camino::{Utf8Path, Utf8PathBuf};
use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use thiserror::Error;
use toml::Value;

use crate::{
    AnalysisOptions, ConfigSource,
    database::effective_database,
    types::{
        BlockingCategory, BlockingConfig, BlockingEntry, CallableParam, DiagnosticSeverity,
        EscapeHatchConfig, ExecutorWrapperConfig, FileEntry, FileKind, FileManifest, OutputFormat,
        PropertyDispatch, StratoConfig,
    },
};

/// Discovery-phase fatal errors.
#[derive(Debug, Error)]
pub enum DiscoverError {
    /// Invalid configuration.
    #[error("{message}")]
    Config {
        /// Human-readable configuration error.
        message: String,
    },
    /// I/O failure.
    #[error(transparent)]
    Io(#[from] io::Error),
    /// No analyzable source files remain.
    #[error("No analyzable source files")]
    NoAnalyzableSourceFiles,
}

type SourceEntry = (Utf8PathBuf, (FileKind, bool));

fn read_sources(entries: &[SourceEntry], previous: &[FileEntry]) -> io::Result<Vec<FileEntry>> {
    let read = |offset: usize, batch: &[SourceEntry]| {
        batch
            .iter()
            .enumerate()
            .map(|(index, (path, (kind, is_first_party)))| {
                let source = fs::read_to_string(path)
                    .map_err(|error| io::Error::new(error.kind(), format!("{path}: {error}")))?;
                // Both manifests are in path order. A membership change
                // can shift the index, so check the path as well as bytes.
                let prior = previous
                    .get(offset + index)
                    .filter(|old| old.path == *path)
                    .or_else(|| {
                        previous
                            .binary_search_by(|f| f.path.cmp(path))
                            .ok()
                            .map(|i| &previous[i])
                    });
                if let Some(old) = prior
                    && old.source.as_str() == source
                    && old.kind == *kind
                    && old.is_first_party == *is_first_party
                {
                    return Ok(old.clone());
                }
                Ok(FileEntry {
                    path: path.clone(),
                    content_hash: strato_cache::sha256_hex(source.as_bytes()),
                    source: source.into(),
                    kind: *kind,
                    is_first_party: *is_first_party,
                })
            })
            .collect::<io::Result<Vec<_>>>()
    };
    let workers = (entries.len() / 24)
        .min(8)
        .min(std::thread::available_parallelism().map_or(1, usize::from));
    if workers < 2 {
        return read(0, entries);
    }
    std::thread::scope(|scope| {
        let chunk = entries.len().div_ceil(workers);
        let tasks: Vec<_> = entries
            .chunks(chunk)
            .enumerate()
            .map(|(index, batch)| {
                (
                    index,
                    batch,
                    std::thread::Builder::new()
                        .spawn_scoped(scope, move || read(index * chunk, batch)),
                )
            })
            .collect();
        let mut files = Vec::with_capacity(entries.len());
        for (index, batch, task) in tasks {
            files.extend(match task {
                Ok(handle) => handle
                    .join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic))?,
                Err(_) => read(index * chunk, batch)?,
            });
        }
        Ok(files)
    })
}

/// Discover and classify Python files for one analysis root.
pub fn discover_project(
    path: impl AsRef<Path>,
    options: &AnalysisOptions,
) -> Result<FileManifest, DiscoverError> {
    discover_paths(&[path], options)
}

/// Collect the requested paths in one project. Project settings and selection are
/// independent: passing a single file must not make that file ty's root directory.
pub fn discover_paths(
    paths: &[impl AsRef<Path>],
    options: &AnalysisOptions,
) -> Result<FileManifest, DiscoverError> {
    rediscover(paths, options, &[])
}

// Always read the bytes. Reuse unchanged allocations and their hashes
// only after an exact comparison, even if the mtime is unchanged.
pub(crate) fn rediscover(
    paths: &[impl AsRef<Path>],
    options: &AnalysisOptions,
    previous: &[FileEntry],
) -> Result<FileManifest, DiscoverError> {
    let (common, selections) = input_paths(paths)?;
    let has_files = selections.iter().any(|selection| selection.is_file());
    let (mut config, scope) = settings(
        &common,
        &options.config,
        options.python_version.is_some(),
        has_files,
    )?;
    config.respect_gitignore &= !options.no_gitignore;
    for stub_path in &mut config.stub_paths {
        *stub_path = normalize_path(stub_path.as_std_path())?;
        if !stub_path.is_dir() {
            return config_error(&format!("Stub root '{stub_path}' is not a directory"));
        }
    }
    let source_base = if common.starts_with(&config.root) {
        &config.root
    } else {
        &common
    };
    let source_roots = source_roots(source_base, &config)?;
    let expand = scope == Scope::Configured || (scope == Scope::Project && has_files);
    let inventory = inventory::Inventory::collect(
        &config,
        &selections,
        &source_roots,
        expand.then_some(source_base),
    )?;
    // Only read selected files. Overlapping selections and stub paths
    // must be reconciled before opening and hashing sources.
    let entries: Vec<_> = inventory.files.into_iter().collect();
    let files = read_sources(&entries, previous)?;

    let blocking_database = effective_database(&config.blocking);
    let escape_hatch_config = EscapeHatchConfig {
        executor_wrappers: config.executor_wrappers.clone(),
    };

    Ok(FileManifest {
        files,
        selected_paths: inventory.selected_paths,
        skipped: inventory.skipped,
        warnings: inventory.warnings,
        source_roots,
        config,
        blocking_database,
        escape_hatch_config,
    })
}

fn input_paths(
    paths: &[impl AsRef<Path>],
) -> Result<(Utf8PathBuf, Vec<Utf8PathBuf>), DiscoverError> {
    let mut selections = paths
        .iter()
        .map(|path| {
            let normalized = normalize_path(path.as_ref())?;
            if !normalized.try_exists()? {
                return config_error(&format!("Input path '{normalized}' does not exist"));
            }
            Ok(normalized)
        })
        .collect::<Result<Vec<_>, DiscoverError>>()?;
    selections.sort();
    selections.dedup();
    let common = selections
        .first()
        .and_then(|first| {
            first.ancestors().find(|ancestor| {
                ancestor.is_dir() && selections.iter().all(|input| input.starts_with(ancestor))
            })
        })
        .ok_or_else(|| DiscoverError::Config {
            message: "Expected input paths in one project".to_owned(),
        })?;
    Ok((common.to_owned(), selections))
}

/// Load effective configuration for `analysis_root`.
pub fn load_config(
    analysis_root: &Utf8Path,
    source: &ConfigSource,
) -> Result<StratoConfig, DiscoverError> {
    settings(analysis_root, source, false, false).map(|(config, _)| config)
}

#[derive(PartialEq, Eq)]
enum Scope {
    Configured,
    Project,
    Selection,
}

/// Ancestors that can own a project. Never inherit another user's markers
/// from the shared temporary directory. Explicitly selecting it still works.
pub fn project_ancestors(root: &Utf8Path) -> impl Iterator<Item = &Utf8Path> {
    let temp = std::env::temp_dir();
    let boundary = temp.canonicalize().unwrap_or(temp);
    root.ancestors()
        .take_while(move |dir| *dir == root || dir.as_std_path() != boundary)
}

fn settings(
    root: &Utf8Path,
    source: &ConfigSource,
    version_override: bool,
    has_files: bool,
) -> Result<(StratoConfig, Scope), DiscoverError> {
    match source {
        ConfigSource::Path(path) => {
            let path = normalize_path(path)?;
            let table = parse_config_file(&path)?;
            let config = config_from_table(&path, &table, version_override)?;
            return Ok((config, Scope::Configured));
        }
        ConfigSource::BuiltInDefaults => {
            return Ok((StratoConfig::defaults(root.to_owned()), Scope::Selection));
        }
        ConfigSource::Defaults => {}
    }
    let mut nearest = None;
    let mut repository = None;
    for ancestor in project_ancestors(root) {
        let pyproject = ancestor.join("pyproject.toml");
        if pyproject.try_exists()? {
            let table = parse_config_file(&pyproject)?;
            if table
                .get("tool")
                .and_then(|tool| tool.get("strato"))
                .is_some()
            {
                return Ok((
                    config_from_table(&pyproject, &table, version_override)?,
                    Scope::Configured,
                ));
            }
            nearest.get_or_insert((pyproject, table));
        }
        if ancestor.join(".git").try_exists()? {
            repository = Some(ancestor);
            break;
        }
    }
    if let Some((path, table)) = nearest {
        return Ok((
            config_from_table(&path, &table, version_override)?,
            Scope::Project,
        ));
    }
    // A bare file in /tmp must not import every other user's files into its
    // graph. Require a project marker or a regular Python package boundary.
    if has_files {
        if let Some(repo) = repository {
            return Ok((StratoConfig::defaults(repo.to_owned()), Scope::Project));
        }
        if let Some(package) = project_ancestors(root)
            .take_while(|dir| is_package(dir))
            .last()
        {
            return Ok((StratoConfig::defaults(package.to_owned()), Scope::Project));
        }
    }
    Ok((StratoConfig::defaults(root.to_owned()), Scope::Selection))
}

fn is_package(path: &Utf8Path) -> bool {
    path.join("__init__.py").is_file() || path.join("__init__.pyi").is_file()
}

fn parse_config_file(path: &Utf8Path) -> Result<toml::Table, DiscoverError> {
    toml::from_str(&fs::read_to_string(path)?).map_err(|error| DiscoverError::Config {
        message: format!("{path}: {error}"),
    })
}

fn config_from_table(
    path: &Utf8Path,
    value: &toml::Table,
    version_override: bool,
) -> Result<StratoConfig, DiscoverError> {
    let root = path
        .parent()
        .unwrap_or_else(|| Utf8Path::new("."))
        .to_path_buf();
    let mut config = StratoConfig::defaults(root.clone());
    let section = value.get("tool").and_then(|tool| tool.get("strato"));
    if !version_override
        && section
            .and_then(|settings| settings.get("python_version"))
            .is_none()
        && let Some(requirement) = value
            .get("project")
            .and_then(|project| project.get("requires-python"))
    {
        config.python_version =
            infer_python(required_string(requirement, "project.requires-python")?)?;
    }
    let Some(section) = section else {
        return Ok(config);
    };
    let strato = required_table(section, "tool.strato")?;
    reject_unknown_keys(
        strato,
        "tool.strato",
        &[
            "src_roots",
            "exclude",
            "respect_gitignore",
            "baseline",
            "diff",
            "fail_on",
            "fail_on_warning",
            "fail_on_unresolved",
            "max_findings",
            "stub_paths",
            "python_version",
            "severity",
            "output_format",
            "cache_dir",
            "cache_enabled",
            "blocking",
            "property-dispatch",
            "executor-wrappers",
        ],
    )?;
    if let Some(src_roots) = strato.get("src_roots") {
        let roots = parse_path_list(src_roots, &root, "src_roots")?;
        if roots.is_empty() {
            return config_error("src_roots must contain at least one directory");
        }
        config.src_roots = Some(roots);
    }
    if let Some(exclude) = strato.get("exclude") {
        config.exclude = parse_string_list(exclude, "exclude")?;
    }
    if let Some(stub_paths) = strato.get("stub_paths") {
        config.stub_paths = parse_path_list(stub_paths, &root, "stub_paths")?;
    }
    if let Some(python_version) = strato.get("python_version") {
        let value = required_string(python_version, "python_version")?;
        crate::validate_python_version(value)?;
        config.python_version = value.to_string();
    }
    parse_policy(strato, &mut config)?;
    if let Some(format) = strato.get("output_format") {
        config.output_format = match required_string(format, "output_format")? {
            "text" => OutputFormat::Text,
            "json" => OutputFormat::Json,
            "sarif" => OutputFormat::Sarif,
            _ => return config_error("Invalid output_format: must be 'text', 'json', or 'sarif'"),
        };
    }
    if let Some(cache_dir) = strato.get("cache_dir") {
        config.cache_dir = root.join(required_string(cache_dir, "cache_dir")?);
    }
    if let Some(blocking) = strato.get("blocking") {
        let table = required_table(blocking, "blocking")?;
        config.blocking = parse_blocking(table, &root)?;
    }
    if let Some(rules) = strato.get("property-dispatch") {
        config.property_dispatch = parse_dispatch(rules)?;
    }
    if let Some(wrappers) = strato.get("executor-wrappers") {
        config.executor_wrappers =
            parse_executor_wrappers(required_table(wrappers, "executor-wrappers")?)?;
    }

    Ok(config)
}

fn parse_policy(strato: &toml::Table, config: &mut StratoConfig) -> Result<(), DiscoverError> {
    for (field, setting) in [
        ("severity", &mut config.severity),
        ("fail_on", &mut config.fail_on),
    ] {
        if let Some(value) = strato.get(field) {
            *setting = match required_string(value, field)? {
                "error" => DiagnosticSeverity::Error,
                "warning" => DiagnosticSeverity::Warning,
                _ => {
                    return config_error(&format!("Invalid {field}: must be 'error' or 'warning'"));
                }
            };
        }
    }
    for (field, setting) in [
        ("cache_enabled", &mut config.cache_enabled),
        ("respect_gitignore", &mut config.respect_gitignore),
        ("fail_on_warning", &mut config.fail_on_warning),
        ("fail_on_unresolved", &mut config.fail_on_unresolved),
    ] {
        if let Some(value) = strato.get(field) {
            *setting = value.as_bool().ok_or_else(|| DiscoverError::Config {
                message: format!("{field} must be a boolean"),
            })?;
        }
    }
    if strato.contains_key("cache_enabled") {
        config.session_enabled = config.cache_enabled;
    }
    if let Some(diff) = strato.get("diff") {
        let diff = required_table(diff, "tool.strato.diff")?;
        reject_unknown_keys(diff, "tool.strato.diff", &["fail_on_coverage_loss"])?;
        if let Some(value) = diff.get("fail_on_coverage_loss") {
            config.diff_fail_on_coverage_loss =
                value.as_bool().ok_or_else(|| DiscoverError::Config {
                    message: "diff.fail_on_coverage_loss must be a boolean".into(),
                })?;
        }
    }
    if let Some(baseline) = strato.get("baseline") {
        config.baseline = Some(config.root.join(required_string(baseline, "baseline")?));
    }
    if let Some(max) = strato.get("max_findings") {
        config.max_findings = max
            .as_integer()
            .and_then(|n| usize::try_from(n).ok())
            .ok_or_else(|| DiscoverError::Config {
                message: "max_findings must be a nonnegative integer".into(),
            })?;
    }
    Ok(())
}

/// Select the first supported Python minor allowing any stable patch release.
/// Testing zero and both sides of each patch boundary handles exclusions,
/// strict lower bounds, wildcard pins and compatible-release specifiers.
fn infer_python(requirement: &str) -> Result<String, DiscoverError> {
    use pep440_rs::{Version, VersionSpecifiers};
    let specifiers =
        requirement
            .parse::<VersionSpecifiers>()
            .map_err(|error| DiscoverError::Config {
                message: format!("Invalid project.requires-python: {error}"),
            })?;
    let candidates: Vec<_> = std::iter::once(0)
        .chain(specifiers.iter().flat_map(|spec| {
            let patch = spec.version().release().get(2).copied().unwrap_or(0);
            [patch, patch.saturating_add(1)]
        }))
        .collect();
    for minor in 7..=15 {
        if candidates
            .iter()
            .any(|&patch| specifiers.contains(&Version::new([3, minor, patch])))
        {
            return Ok(format!("3.{minor}"));
        }
    }
    config_error(&format!(
        "No supported Python version satisfies project.requires-python = '{requirement}'. Set python_version explicitly to override."
    ))
}

fn reject_unknown_keys(
    table: &toml::Table,
    section: &str,
    allowed: &[&str],
) -> Result<(), DiscoverError> {
    if let Some(key) = table.keys().find(|key| !allowed.contains(&key.as_str())) {
        return config_error(&format!(
            "Unknown key '{key}' in [{section}]. Valid keys: {}",
            allowed.join(", ")
        ));
    }
    Ok(())
}

fn required_table<'a>(value: &'a Value, name: &str) -> Result<&'a toml::Table, DiscoverError> {
    value.as_table().ok_or_else(|| DiscoverError::Config {
        message: format!("{name} must be a table"),
    })
}

fn source_roots(
    analysis_root: &Utf8Path,
    config: &StratoConfig,
) -> Result<Vec<Utf8PathBuf>, DiscoverError> {
    let roots = if let Some(configured) = &config.src_roots {
        configured.clone()
    } else {
        auto_source_roots(analysis_root)?
    };
    for root in &roots {
        if !root.is_dir() {
            return config_error(&format!("Source root '{root}' does not exist"));
        }
    }
    roots
        .iter()
        .map(|root| normalize_path(root.as_std_path()))
        .collect()
}

fn auto_source_roots(analysis_root: &Utf8Path) -> Result<Vec<Utf8PathBuf>, DiscoverError> {
    let pyproject = analysis_root.join("pyproject.toml");
    if pyproject.exists() {
        let text = fs::read_to_string(&pyproject)?;
        if let Ok(table) = toml::from_str::<toml::Table>(&text) {
            let value = Value::Table(table);
            if let Some(where_value) = value
                .get("tool")
                .and_then(|tool| tool.get("setuptools"))
                .and_then(|setuptools| setuptools.get("packages"))
                .and_then(|packages| packages.get("find"))
                .and_then(|find| find.get("where"))
            {
                let roots = parse_path_list(where_value, analysis_root, "where")?;
                if !roots.is_empty() {
                    let mut roots = roots;
                    if !roots.iter().any(|root| root == analysis_root) {
                        roots.push(analysis_root.to_owned());
                    }
                    return Ok(roots);
                }
            }
        }
    }
    // A selected package is the analysis boundary, not its own import root.
    // Climb only regular packages. The selection intersection still prevents
    // discovery from pulling in any siblings outside the requested paths.
    let mut import_root = analysis_root;
    while is_package(import_root) {
        let Some(parent) = import_root.parent() else {
            break;
        };
        import_root = parent;
    }
    if import_root != analysis_root {
        return Ok(vec![import_root.to_owned()]);
    }
    let src = analysis_root.join("src");
    if src.is_dir() {
        return Ok(vec![src, analysis_root.to_path_buf()]);
    }
    Ok(vec![analysis_root.to_path_buf()])
}

fn compile_excludes(patterns: &[String]) -> Result<GlobSet, DiscoverError> {
    let invalid = |error: globset::Error| DiscoverError::Config {
        message: format!("Invalid exclude glob: {error}"),
    };
    let mut globs = GlobSetBuilder::new();
    for pattern in patterns {
        let pattern = pattern.strip_suffix("/**").unwrap_or(pattern);
        globs.add(
            GlobBuilder::new(pattern)
                .literal_separator(true)
                .build()
                .map_err(invalid)?,
        );
    }
    globs.build().map_err(invalid)
}

fn parse_path_list(
    value: &Value,
    root: &Utf8Path,
    field: &str,
) -> Result<Vec<Utf8PathBuf>, DiscoverError> {
    Ok(parse_string_list(value, field)?
        .into_iter()
        .map(|path| root.join(path))
        .collect())
}

fn parse_string_list(value: &Value, field: &str) -> Result<Vec<String>, DiscoverError> {
    value
        .as_array()
        .ok_or_else(|| DiscoverError::Config {
            message: format!("{field} must be a list of strings"),
        })?
        .iter()
        .map(|item| {
            item.as_str()
                .filter(|value| !value.trim().is_empty())
                .map(ToString::to_string)
                .ok_or_else(|| DiscoverError::Config {
                    message: format!("{field} must be a list of strings"),
                })
        })
        .collect()
}

fn library_files(
    table: &toml::Table,
    root: &Utf8Path,
) -> Result<Vec<crate::rules::Library>, DiscoverError> {
    let mut libraries = Vec::new();
    if let Some(files) = table.get("library_files") {
        for path in parse_path_list(files, root, "blocking.library_files")? {
            let contents = std::fs::read_to_string(&path).map_err(|e| DiscoverError::Config {
                message: format!("{path}: {e}"),
            })?;
            let library = crate::rules::Library::parse(&contents, true).map_err(|message| {
                DiscoverError::Config {
                    message: format!("{path}: {message}"),
                }
            })?;
            libraries.push(library);
        }
    }

    Ok(libraries)
}

fn parse_additions(table: &toml::Table, config: &mut BlockingConfig) -> Result<(), DiscoverError> {
    if let Some(add) = table.get("add") {
        for entry in add.as_array().ok_or_else(|| DiscoverError::Config {
            message: "blocking.add must be a list".to_string(),
        })? {
            if let Some(name) = entry.as_str() {
                if !dotted_name(name)
                    || !name.contains('.')
                    || config.add.iter().any(|e| e.name == name)
                {
                    return config_error(&format!(
                        "Invalid or duplicate blocking.add entry '{name}'"
                    ));
                }
                config.add.push(BlockingEntry {
                    name: name.into(),
                    category: BlockingCategory::Other,
                    help: "Use an async alternative (project rule)".into(),
                });
                continue;
            }
            let entry = entry.as_table().ok_or_else(|| DiscoverError::Config {
                message: "blocking.add entries must be tables".to_string(),
            })?;
            reject_unknown_keys(
                entry,
                "tool.strato.blocking.add",
                &["name", "help", "category"],
            )?;
            let name = required_table_string(entry, "name")?.to_string();
            if !dotted_name(&name) || !name.contains('.') {
                return config_error("blocking.add name must be a qualified callable");
            }
            if config.add.iter().any(|other| other.name == name) {
                return config_error(&format!("Duplicate blocking.add entry '{name}'"));
            }
            let help = required_table_string(entry, "help")?.to_string();
            let category = required_table_string(entry, "category")?;
            let category = BlockingCategory::parse(category).ok_or_else(|| DiscoverError::Config {
                message: format!("Unknown category '{category}'. Valid: sleep, network-io, file-io, subprocess, database-io, user-input, other"),
            })?;
            config.add.push(BlockingEntry {
                name,
                help,
                category,
            });
        }
    }
    Ok(())
}

fn parse_blocking(
    table: &toml::Table,
    root: &camino::Utf8Path,
) -> Result<BlockingConfig, DiscoverError> {
    reject_unknown_keys(
        table,
        "tool.strato.blocking",
        &[
            "add",
            "remove",
            "blocking_modules",
            "rules",
            "library_files",
        ],
    )?;
    let mut config = BlockingConfig {
        libraries: library_files(table, root)?,
        ..Default::default()
    };
    parse_additions(table, &mut config)?;
    if let Some(value) = table.get("rules") {
        let rules = crate::rules::parse_rules(value.clone())
            .map_err(|message| DiscoverError::Config { message })?;
        for mut rule in rules {
            rule.entry.help.push_str(" [project rule]");
            let name = rule.entry.name.clone();
            if config.add.iter().any(|e| e.name == name)
                || config.rules.insert(name.clone(), rule).is_some()
            {
                return config_error(&format!("Duplicate blocking rule '{name}'"));
            }
        }
    }
    if let Some(remove) = table.get("remove") {
        config.remove = parse_string_list(remove, "blocking.remove")?
            .into_iter()
            .collect();
    }
    if !config.remove.is_empty() {
        let builtins = effective_database(&BlockingConfig::default());
        for removed in &config.remove {
            if !builtins.entries.contains_key(removed) && !crate::overrides::known_entry(removed) {
                return config_error(&format!("Unknown built-in '{removed}' in blocking.remove"));
            }
        }
    }
    if let Some(modules) = table.get("blocking_modules") {
        config.blocking_modules = parse_string_list(modules, "blocking.blocking_modules")?
            .into_iter()
            .collect();
        if config
            .blocking_modules
            .iter()
            .any(|name| !dotted_name(name))
        {
            return config_error("blocking_modules must contain dotted module names");
        }
    }
    Ok(config)
}

pub(crate) fn parse_dispatch(value: &Value) -> Result<BTreeSet<PropertyDispatch>, DiscoverError> {
    let rules: Vec<PropertyDispatch> =
        value
            .clone()
            .try_into()
            .map_err(|error| DiscoverError::Config {
                message: format!("Invalid property-dispatch: {error}"),
            })?;
    let mut result = BTreeSet::new();
    for rule in rules {
        if [&rule.caller, &rule.declared, &rule.implementation]
            .iter()
            .any(|name| !dotted_name(name) || !name.contains('.'))
            || rule.declared == rule.implementation
            || rule.declared.rsplit('.').next() != rule.implementation.rsplit('.').next()
        {
            return config_error(
                "property-dispatch requires a qualified caller and distinct qualified getters of the same name",
            );
        }
        if !result.insert(rule) {
            return config_error("Duplicate property-dispatch rule");
        }
    }
    Ok(result)
}

fn parse_executor_wrappers(
    table: &toml::Table,
) -> Result<BTreeMap<String, ExecutorWrapperConfig>, DiscoverError> {
    let mut wrappers = BTreeMap::new();
    for (name, value) in table {
        if !dotted_name(name) || !name.contains('.') {
            return config_error(&format!(
                "Executor wrapper '{name}' must be a qualified callable"
            ));
        }
        let wrapper = value.as_table().ok_or_else(|| DiscoverError::Config {
            message: format!("Executor wrapper '{name}' must be a table"),
        })?;
        reject_unknown_keys(
            wrapper,
            &format!("tool.strato.executor-wrappers.{name}"),
            &["callable_param"],
        )?;
        let callable_param =
            wrapper
                .get("callable_param")
                .ok_or_else(|| DiscoverError::Config {
                    message: format!(
                        "Executor wrapper '{name}' missing required field 'callable_param'"
                    ),
                })?;
        let callable_param = if let Some(index) = callable_param.as_integer() {
            let index = u64::try_from(index).map_err(|_| DiscoverError::Config {
                message: format!("Executor wrapper '{name}' callable_param must be an integer index or keyword name"),
            })?;
            CallableParam::Position(index)
        } else if let Some(keyword) = callable_param.as_str().filter(|param| identifier(param)) {
            CallableParam::Keyword(keyword.to_string())
        } else {
            return config_error(&format!(
                "Executor wrapper '{name}' callable_param must be an integer index or keyword name"
            ));
        };
        wrappers.insert(name.clone(), ExecutorWrapperConfig { callable_param });
    }
    Ok(wrappers)
}

fn required_string<'a>(value: &'a Value, field: &str) -> Result<&'a str, DiscoverError> {
    value
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| DiscoverError::Config {
            message: format!("{field} must be a string"),
        })
}

fn required_table_string<'a>(
    table: &'a toml::Table,
    field: &str,
) -> Result<&'a str, DiscoverError> {
    table
        .get(field)
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| DiscoverError::Config {
            message: if field == "name" {
                "Blocking entry missing required field 'name'".to_string()
            } else {
                format!("Blocking entry missing required field '{field}'")
            },
        })
}

fn identifier(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c == '_' || unicode_ident::is_xid_start(c))
        && chars.all(unicode_ident::is_xid_continue)
}

pub(crate) fn dotted_name(name: &str) -> bool {
    name.split('.').all(identifier)
}

fn config_error<T>(message: &str) -> Result<T, DiscoverError> {
    Err(DiscoverError::Config {
        message: message.to_string(),
    })
}

fn normalize_path(path: &Path) -> Result<Utf8PathBuf, DiscoverError> {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };
    Utf8PathBuf::from_path_buf(if absolute.exists() {
        absolute.canonicalize()?
    } else {
        absolute
    })
    .map_err(|path| DiscoverError::Config {
        message: format!("Path is not valid UTF-8: {}", path.display()),
    })
}
