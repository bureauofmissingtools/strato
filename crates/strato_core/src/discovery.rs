//! Phase 1 discovery and configuration loading.

use std::{collections::BTreeMap, fs, io, path::Path};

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
        StratoConfig,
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
    let (common, selections) = input_paths(paths)?;
    let mut config = load_config(&common, &options.config)?;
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
    let mut source_roots = source_roots(source_base, &config)?;
    let mut files = BTreeMap::new();
    let excludes = compile_excludes(&config.exclude)?;

    // Explicit input outside an auto-detected src/ is still an input.
    if config.src_roots.is_none()
        && selections.iter().any(|selection| {
            !source_roots
                .iter()
                .any(|root| root.starts_with(selection) || selection.starts_with(root))
        })
    {
        source_roots.push(common);
    }
    for source_root in &source_roots {
        for selected in &selections {
            let start = if source_root.starts_with(selected) {
                source_root
            } else if selected.starts_with(source_root) {
                selected
            } else {
                continue;
            };
            collect_python_files(start, &config, &excludes, true, &mut files)?;
        }
    }
    if let Some(modules) = &options.first_party_modules {
        if modules.is_empty()
            || modules
                .iter()
                .any(|module| module.split('.').any(str::is_empty))
        {
            return config_error("Expected a comma-separated list of first-party module names");
        }
        files.retain(|path, _| {
            source_roots.iter().any(|root| {
                let Ok(relative) = path.strip_prefix(root) else {
                    return false;
                };
                let stem = relative.with_extension("");
                let dotted = stem.as_str().replace(['/', '\\'], ".");
                modules.iter().any(|module| {
                    dotted == *module
                        || dotted
                            .strip_prefix(module)
                            .is_some_and(|tail| tail.starts_with('.'))
                })
            })
        });
    }
    for stub_path in &config.stub_paths {
        collect_python_files(stub_path, &config, &excludes, false, &mut files)?;
    }

    if !files
        .values()
        .any(|&(kind, first_party)| kind == FileKind::Source && first_party)
    {
        return Err(DiscoverError::NoAnalyzableSourceFiles);
    }
    // Only read selected files. Overlapping selections, stub paths and the
    // module filter must be reconciled before opening and hashing sources.
    let files = files
        .into_iter()
        .map(|(path, (kind, is_first_party))| {
            let source = fs::read_to_string(&path)
                .map_err(|error| io::Error::new(error.kind(), format!("{path}: {error}")))?;
            Ok(FileEntry {
                path,
                content_hash: strato_cache::sha256_hex(source.as_bytes()),
                source: source.into(),
                kind,
                is_first_party,
            })
        })
        .collect::<io::Result<Vec<_>>>()?;

    let blocking_database = effective_database(&config.blocking);
    let escape_hatch_config = EscapeHatchConfig {
        executor_wrappers: config.executor_wrappers.clone(),
    };

    Ok(FileManifest {
        files,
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
    match source {
        ConfigSource::Defaults => load_auto_config(analysis_root),
        ConfigSource::BuiltInDefaults => Ok(StratoConfig::defaults(analysis_root.to_path_buf())),
        ConfigSource::Path(path) => load_config_path(&normalize_path(path)?),
    }
}

fn load_auto_config(analysis_root: &Utf8Path) -> Result<StratoConfig, DiscoverError> {
    let mut nearest = None;
    for ancestor in analysis_root.ancestors() {
        let pyproject = ancestor.join("pyproject.toml");
        if !pyproject.try_exists()? {
            continue;
        }
        let table = parse_config_file(&pyproject)?;
        if table
            .get("tool")
            .and_then(|tool| tool.get("strato"))
            .is_some()
        {
            return config_from_table(&pyproject, &table);
        }
        nearest.get_or_insert(ancestor);
    }
    Ok(StratoConfig::defaults(
        nearest.unwrap_or(analysis_root).to_owned(),
    ))
}

fn parse_config_file(path: &Utf8Path) -> Result<toml::Table, DiscoverError> {
    toml::from_str(&fs::read_to_string(path)?).map_err(|error| DiscoverError::Config {
        message: format!("{path}: {error}"),
    })
}

fn load_config_path(path: &Utf8Path) -> Result<StratoConfig, DiscoverError> {
    config_from_table(path, &parse_config_file(path)?)
}

fn config_from_table(path: &Utf8Path, value: &toml::Table) -> Result<StratoConfig, DiscoverError> {
    let root = path
        .parent()
        .unwrap_or_else(|| Utf8Path::new("."))
        .to_path_buf();
    let mut config = StratoConfig::defaults(root.clone());
    let Some(section) = value.get("tool").and_then(|tool| tool.get("strato")) else {
        return Ok(config);
    };
    let strato = required_table(section, "tool.strato")?;
    reject_unknown_keys(
        strato,
        "tool.strato",
        &[
            "src_roots",
            "exclude",
            "stub_paths",
            "python_version",
            "intervention_strategy",
            "severity",
            "output_format",
            "cache_dir",
            "cache_enabled",
            "blocking",
            "executor-wrappers",
        ],
    )?;
    if let Some(src_roots) = strato.get("src_roots") {
        config.src_roots = Some(parse_path_list(src_roots, &root, "src_roots")?);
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
    if let Some(strategy) = strato.get("intervention_strategy") {
        config.intervention_strategy = match required_string(strategy, "intervention_strategy")? {
            "first-party-deepest" => crate::types::InterventionStrategy::FirstPartyDeepest,
            "async-boundary" => crate::types::InterventionStrategy::AsyncBoundary,
            _ => {
                return config_error(
                    "Invalid strategy: must be 'first-party-deepest' or 'async-boundary'",
                );
            }
        };
    }
    if let Some(severity) = strato.get("severity") {
        config.severity = match required_string(severity, "severity")? {
            "error" => DiagnosticSeverity::Error,
            "warning" => DiagnosticSeverity::Warning,
            _ => return config_error("Invalid severity: must be 'error' or 'warning'"),
        };
    }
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
    if let Some(cache_enabled) = strato.get("cache_enabled") {
        config.cache_enabled = cache_enabled
            .as_bool()
            .ok_or_else(|| DiscoverError::Config {
                message: "cache_enabled must be a boolean".to_string(),
            })?;
    }
    if let Some(blocking) = strato.get("blocking") {
        config.blocking = parse_blocking(required_table(blocking, "blocking")?)?;
    }
    if let Some(wrappers) = strato.get("executor-wrappers") {
        config.executor_wrappers =
            parse_executor_wrappers(required_table(wrappers, "executor-wrappers")?)?;
    }

    Ok(config)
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
                    return Ok(roots);
                }
            }
        }
    }
    // A selected package is the analysis boundary, not its own import root.
    // Climb only regular packages. The selection intersection still prevents
    // discovery from pulling in any siblings outside the requested paths.
    let mut import_root = analysis_root;
    while import_root.join("__init__.py").is_file() || import_root.join("__init__.pyi").is_file() {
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
        return Ok(vec![src]);
    }
    Ok(vec![analysis_root.to_path_buf()])
}

fn collect_python_files(
    root: &Utf8Path,
    config: &StratoConfig,
    excludes: &GlobSet,
    first_party: bool,
    files: &mut BTreeMap<Utf8PathBuf, (FileKind, bool)>,
) -> Result<(), DiscoverError> {
    if !root.exists() {
        return config_error(&format!("Source root '{root}' does not exist"));
    }
    let mut stack = vec![root.to_path_buf()];
    while let Some(path) = stack.pop() {
        let relative = path.strip_prefix(&config.root).unwrap_or(&path);
        if relative
            .ancestors()
            .any(|ancestor| excludes.is_match(ancestor))
        {
            continue;
        }
        // Skip symlinks (including directory cycles) and non-regular files.
        let metadata = fs::symlink_metadata(&path)?;
        if metadata.is_dir() {
            if matches!(
                path.file_name(),
                Some(
                    ".git"
                        | ".hg"
                        | ".svn"
                        | ".venv"
                        | "venv"
                        | ".tox"
                        | ".nox"
                        | "__pycache__"
                        | ".strato_cache"
                        | "site-packages"
                )
            ) || path.join("pyvenv.cfg").is_file()
            {
                continue;
            }
            let mut children = fs::read_dir(&path)?.collect::<Result<Vec<_>, _>>()?;
            children.sort_by_key(std::fs::DirEntry::path);
            for child in children.into_iter().rev() {
                stack.push(Utf8PathBuf::from_path_buf(child.path()).map_err(|path| {
                    DiscoverError::Config {
                        message: format!("Path is not valid UTF-8: {}", path.display()),
                    }
                })?);
            }
            continue;
        }
        if !metadata.is_file() {
            continue;
        }
        let kind = match path.extension() {
            Some("py") if first_party => FileKind::Source,
            Some("pyi") => FileKind::Stub,
            _ => continue,
        };
        files.insert(path, (kind, first_party));
    }
    Ok(())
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
                .map(ToString::to_string)
                .ok_or_else(|| DiscoverError::Config {
                    message: format!("{field} must be a list of strings"),
                })
        })
        .collect()
}

fn parse_blocking(table: &toml::Table) -> Result<BlockingConfig, DiscoverError> {
    reject_unknown_keys(
        table,
        "tool.strato.blocking",
        &["add", "remove", "blocking_modules"],
    )?;
    let mut config = BlockingConfig::default();
    if let Some(add) = table.get("add") {
        for entry in add.as_array().ok_or_else(|| DiscoverError::Config {
            message: "blocking.add must be a list".to_string(),
        })? {
            let entry = entry.as_table().ok_or_else(|| DiscoverError::Config {
                message: "blocking.add entries must be tables".to_string(),
            })?;
            reject_unknown_keys(
                entry,
                "tool.strato.blocking.add",
                &["name", "help", "category"],
            )?;
            let name = required_table_string(entry, "name")?.to_string();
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
    if let Some(remove) = table.get("remove") {
        config.remove = parse_string_list(remove, "blocking.remove")?
            .into_iter()
            .collect();
    }
    if let Some(modules) = table.get("blocking_modules") {
        config.blocking_modules = parse_string_list(modules, "blocking.blocking_modules")?
            .into_iter()
            .collect();
    }
    Ok(config)
}

fn parse_executor_wrappers(
    table: &toml::Table,
) -> Result<BTreeMap<String, ExecutorWrapperConfig>, DiscoverError> {
    let mut wrappers = BTreeMap::new();
    for (name, value) in table {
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
        } else if let Some(keyword) = callable_param.as_str() {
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
    value.as_str().ok_or_else(|| DiscoverError::Config {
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
        .ok_or_else(|| DiscoverError::Config {
            message: if field == "name" {
                "Blocking entry missing required field 'name'".to_string()
            } else {
                format!("Blocking entry missing required field '{field}'")
            },
        })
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
