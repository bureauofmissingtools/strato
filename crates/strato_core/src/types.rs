//! Shared Strato core data types.

use std::collections::{BTreeMap, BTreeSet};

use camino::Utf8PathBuf;

/// File manifest produced by discovery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileManifest {
    /// Discovered Python files in deterministic path order.
    pub files: Vec<FileEntry>,
    /// Selected Python paths, before expansion to a project-wide graph.
    pub selected_paths: BTreeSet<Utf8PathBuf>,
    /// Pruned paths and the reason for exclusion.
    pub skipped: BTreeMap<Utf8PathBuf, String>,
    /// Warnings for explicitly requested inputs that were skipped.
    pub warnings: Vec<AnalysisWarning>,
    /// Effective first-party source roots.
    pub source_roots: Vec<Utf8PathBuf>,
    /// Effective loaded configuration.
    pub config: StratoConfig,
    /// Effective blocking database after config additions/removals.
    pub blocking_database: BlockingDatabase,
    /// Executor wrapper escape hatch config.
    pub escape_hatch_config: EscapeHatchConfig,
}

/// One discovered Python file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileEntry {
    /// Absolute normalized file path.
    pub path: Utf8PathBuf,
    /// Source snapshot shared by discovery, ty and reporting for this run only.
    pub source: std::sync::Arc<String>,
    /// Lowercase SHA-256 content hash.
    pub content_hash: String,
    /// Source or stub classification.
    pub kind: FileKind,
    /// True when the file is under a first-party source root.
    pub is_first_party: bool,
}

/// Effective Strato configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)]
pub struct StratoConfig {
    /// Directory relative paths in this config resolve against.
    pub root: Utf8PathBuf,
    /// Explicit source roots, before auto-detection.
    pub src_roots: Option<Vec<Utf8PathBuf>>,
    /// Exclude globs from `[tool.strato]`.
    pub exclude: Vec<String>,
    /// Apply nested .gitignore files during traversal.
    pub respect_gitignore: bool,
    /// Optional project-relative or absolute JSON baseline, resolved to an absolute path.
    pub baseline: Option<Utf8PathBuf>,
    /// Minimum finding severity that counts toward the exit status.
    pub fail_on: DiagnosticSeverity,
    /// Return an unsuccessful status on recoverable analysis warnings.
    pub fail_on_warning: bool,
    /// Return an unsuccessful status if a call could not be resolved.
    pub fail_on_unresolved: bool,
    /// Reject coverage losses when comparing Git revisions.
    pub diff_fail_on_coverage_loss: bool,
    /// Number of qualifying findings tolerated before failing.
    pub max_findings: usize,
    /// Additional third-party stub paths.
    pub stub_paths: Vec<Utf8PathBuf>,
    /// Python version string for later ty initialization.
    pub python_version: String,
    /// Diagnostic severity.
    pub severity: DiagnosticSeverity,
    /// Output format.
    pub output_format: OutputFormat,
    /// Cache directory.
    pub cache_dir: Utf8PathBuf,
    /// Whether cache use is enabled.
    pub cache_enabled: bool,
    /// Permit a local client to retain the in-memory analysis session.
    pub session_enabled: bool,
    /// Blocking database user overrides.
    pub blocking: BlockingConfig,
    /// Known runtime property dispatch for selected first-party callers.
    pub property_dispatch: BTreeSet<PropertyDispatch>,
    /// Configured executor wrappers.
    pub executor_wrappers: BTreeMap<String, ExecutorWrapperConfig>,
}

impl StratoConfig {
    /// Return default config rooted at `root`.
    #[must_use]
    pub fn defaults(root: Utf8PathBuf) -> Self {
        Self {
            cache_dir: root.join(".strato_cache"),
            root,
            src_roots: None,
            exclude: Vec::new(),
            stub_paths: Vec::new(),
            python_version: "3.9".to_string(),
            severity: DiagnosticSeverity::Error,
            output_format: OutputFormat::Text,
            cache_enabled: false,
            session_enabled: true,
            respect_gitignore: true,
            baseline: None,
            fail_on: DiagnosticSeverity::Error,
            diff_fail_on_coverage_loss: false,
            fail_on_warning: false,
            fail_on_unresolved: false,
            max_findings: 0,
            blocking: BlockingConfig::default(),
            property_dispatch: BTreeSet::new(),
            executor_wrappers: BTreeMap::new(),
        }
    }
}

/// A project-declared runtime override for a statically resolved getter.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PropertyDispatch {
    /// Qualified function containing the property read.
    pub caller: String,
    /// Getter statically resolved at the read.
    pub declared: String,
    /// Additional concrete getter reachable in this deployment.
    pub implementation: String,
}

/// Blocking config additions and removals.
#[derive(serde::Serialize, Debug, Clone, Default, PartialEq, Eq)]
pub struct BlockingConfig {
    /// Custom blocking entries to add.
    pub add: Vec<BlockingEntry>,
    /// Additional per-call rules for this project.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub rules: BTreeMap<String, crate::rules::Rule>,
    /// Explicit distribution- and release-specific rule sets.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub libraries: Vec<crate::rules::Library>,
    /// Qualified names to remove.
    pub remove: BTreeSet<String>,
    /// Module prefixes that are always blocking.
    pub blocking_modules: BTreeSet<String>,
}

/// Blocking function database.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BlockingDatabase {
    /// User-supplied rules may also match first-party definitions.
    pub configured_entries: BTreeSet<String>,
    /// Rules evaluated independently for each invocation.
    pub rules: BTreeMap<String, crate::rules::Rule>,
    /// Implementation prefixes mapped to public names by the library catalog.
    pub aliases: BTreeMap<String, String>,
    /// Blocking entries by qualified name.
    pub entries: BTreeMap<String, BlockingEntry>,
    /// Blocking module prefixes.
    pub blocking_modules: BTreeSet<String>,
}

impl BlockingDatabase {
    /// Return the configured canonical blocking name for an alias.
    #[must_use]
    pub fn canonical_name<'a>(&'a self, qualified_name: &'a str) -> Option<&'a str> {
        if self.entries.contains_key(qualified_name) {
            return Some(qualified_name);
        }
        // Public API aliases of definitions in library implementation modules.
        for (i, _) in qualified_name.rmatch_indices('.') {
            let owner = &qualified_name[..i];
            if let Some(public) = self.aliases.get(owner) {
                let suffix = &qualified_name[owner.len()..];
                return self
                    .entries
                    .get_key_value(&format!("{public}{suffix}"))
                    .map(|(name, _)| name.as_str());
            }
        }
        for (implementation, public) in [
            ("sqlite3.dbapi2.", "sqlite3."),
            ("_sqlite3.", "sqlite3."),
            ("_socket.", "socket."),
            ("_queue.SimpleQueue.", "queue.SimpleQueue."),
            ("_thread.LockType.", "threading.Lock."),
            ("_thread.lock.", "threading.Lock."),
            ("_thread.RLock.", "threading.RLock."),
            ("threading._RLock.", "threading.RLock."),
            ("concurrent.futures._base.", "concurrent.futures."),
            ("_io.", "io."),
            ("posixpath.", "os.path."),
            ("ntpath.", "os.path."),
            ("genericpath.", "os.path."),
            ("posix.", "os."),
            ("nt.", "os."),
            ("pathlib._local.Path.", "pathlib.Path."),
            ("pathlib.PosixPath.", "pathlib.Path."),
            ("pathlib.WindowsPath.", "pathlib.Path."),
        ] {
            if let Some(member) = qualified_name.strip_prefix(implementation) {
                return self
                    .entries
                    .get_key_value(&format!("{public}{member}"))
                    .map(|(name, _)| name.as_str());
            }
        }
        None
    }

    /// First-party modules that shadow library names only inherit explicit rules.
    #[must_use]
    pub fn matches_configured_target(&self, name: &str) -> bool {
        self.configured_entries.contains(name)
            || (!self.configured_entries.is_empty()
                && self
                    .canonical_name(name)
                    .is_some_and(|public| self.configured_entries.contains(public)))
            || self
                .blocking_modules
                .iter()
                .any(|prefix| module_boundary_matches(prefix, name))
    }

    /// Return whether a facade-provided qualified target is effectively blocking.
    #[must_use]
    pub fn matches_blocking_target(&self, qualified_name: &str) -> bool {
        self.canonical_name(qualified_name).is_some()
            || self
                .blocking_modules
                .iter()
                .any(|prefix| module_boundary_matches(prefix, qualified_name))
    }
}

fn module_boundary_matches(prefix: &str, qualified_name: &str) -> bool {
    qualified_name == prefix
        || qualified_name
            .strip_prefix(prefix)
            .is_some_and(|suffix| suffix.starts_with('.'))
}

/// One blocking callable entry.
#[derive(serde::Serialize, Debug, Clone, PartialEq, Eq)]
pub struct BlockingEntry {
    /// Qualified callable name.
    pub name: String,
    /// Help text used by later reporting phases.
    pub help: String,
    /// Blocking category.
    pub category: BlockingCategory,
}

/// Blocking categories from the documented schema.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Deserialize, serde::Serialize,
)]
#[serde(rename_all = "kebab-case")]
pub enum BlockingCategory {
    /// Sleep APIs.
    Sleep,
    /// Network I/O.
    NetworkIo,
    /// File I/O.
    FileIo,
    /// Subprocess APIs.
    Subprocess,
    /// Database I/O.
    DatabaseIo,
    /// User input.
    UserInput,
    /// Other blocking work.
    Other,
}

impl BlockingCategory {
    /// Parse a documented category string.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "sleep" => Self::Sleep,
            "network-io" => Self::NetworkIo,
            "file-io" => Self::FileIo,
            "subprocess" => Self::Subprocess,
            "database-io" => Self::DatabaseIo,
            "user-input" => Self::UserInput,
            "other" => Self::Other,
            _ => return None,
        })
    }

    /// Return the documented category string.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Sleep => "sleep",
            Self::NetworkIo => "network-io",
            Self::FileIo => "file-io",
            Self::Subprocess => "subprocess",
            Self::DatabaseIo => "database-io",
            Self::UserInput => "user-input",
            Self::Other => "other",
        }
    }
}

/// Executor wrapper escape hatch configuration.
#[derive(serde::Serialize, Debug, Clone, PartialEq, Eq)]
pub struct ExecutorWrapperConfig {
    /// Which wrapper parameter receives the callable.
    pub callable_param: CallableParam,
}

/// Callable parameter selector.
#[derive(serde::Serialize, Debug, Clone, PartialEq, Eq)]
pub enum CallableParam {
    /// Positional parameter index.
    Position(u64),
    /// Keyword parameter name.
    Keyword(String),
}

/// Escape hatch config used by later annotation phases.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EscapeHatchConfig {
    /// Executor wrappers keyed by qualified name.
    pub executor_wrappers: BTreeMap<String, ExecutorWrapperConfig>,
}

/// Diagnostic severity setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiagnosticSeverity {
    /// Error severity.
    Error,
    /// Warning severity.
    Warning,
}

/// Output format setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputFormat {
    /// Text output.
    Text,
    /// JSON output.
    Json,
    /// SARIF output.
    Sarif,
}

/// Recoverable analysis warning collected without halting later phases.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AnalysisWarning {
    /// An explicitly selected path was not included in the graph.
    SkippedInput {
        /// Input path the user selected.
        path: Utf8PathBuf,
        /// Reason discovery pruned this path.
        reason: String,
    },
    /// A Python syntax error reported by the parser of record.
    SyntaxError {
        /// File containing the syntax error.
        path: Utf8PathBuf,
        /// Human-readable parser message.
        error: String,
    },
    /// A recoverable adapter-boundary failure.
    Adapter {
        /// File being queried, when known.
        path: Option<Utf8PathBuf>,
        /// Human-readable adapter message.
        error: String,
    },
    /// Missing import in a source file.
    Import {
        /// File containing the import.
        path: Option<Utf8PathBuf>,
        /// Human-readable warning message.
        message: String,
    },
    /// Local definitions or sources were not included in analysis.
    Coverage {
        /// File referring to a skipped source or definition.
        path: Option<Utf8PathBuf>,
        /// Human-readable warning message.
        message: String,
    },
    /// A non-fatal conflict with the configured environment or policy.
    Configuration {
        /// File containing the issue.
        path: Option<Utf8PathBuf>,
        /// Human-readable warning message.
        message: String,
    },
    /// Advisory about the coverage of installed library versions.
    LibraryOverride {
        /// Explanation and any applicable update instructions.
        message: String,
    },
    /// General recoverable analysis warning.
    General {
        /// File containing the warning.
        path: Option<Utf8PathBuf>,
        /// Human-readable warning message.
        message: String,
    },
}

// These Strato-owned structures are shared by the parser and the syntax
// cache. Only normalized syntax crosses this boundary, never semantic facts.
pub use strato_cache::{
    CachedFileKind as FileKind, CallSiteSyntax, ClassSyntax, ContextSyntax, FileSyntax,
    FunctionSyntax, ImportSyntax, SyntaxLocation as SourceLocation,
};

/// In-memory semantic facts for one analysis run.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SemanticFacts {
    /// Run-local cache initialization and invalidation evidence by source.
    pub caches: BTreeMap<Utf8PathBuf, strato_ty_adapter::facade::CacheFacts>,
    /// First-party coroutine definitions submitted to an explicitly selected loop.
    pub submitted: BTreeSet<String>,
    /// Python sources resolved but absent from the graph, grouped by importer.
    pub unselected_definitions: BTreeMap<Utf8PathBuf, BTreeSet<Utf8PathBuf>>,
    /// Byte ranges of unresolved calls by source.
    pub unresolved_sites: BTreeMap<Utf8PathBuf, Vec<strato_ty_adapter::targets::UnresolvedSite>>,
    /// Resolved unconditional module dependencies by source file.
    pub startup_imports: BTreeMap<Utf8PathBuf, BTreeSet<Utf8PathBuf>>,
    /// All missing imports, even where public API aliases support some calls.
    pub unresolved_imports: BTreeMap<Utf8PathBuf, BTreeSet<String>>,
    /// Calls skipped because no target was proven.
    pub unresolved_calls: usize,
    /// Stub decorators are metadata, distinct from executable calls.
    pub stub_annotations: BTreeMap<Utf8PathBuf, Vec<SemanticCall>>,
    /// Canonical module by file, including configured stubs.
    pub module_names: BTreeMap<Utf8PathBuf, String>,
    /// Resolved call facts by path.
    pub calls_by_path: BTreeMap<Utf8PathBuf, Vec<SemanticCall>>,
    /// Recoverable warnings encountered while querying semantics.
    pub warnings: Vec<AnalysisWarning>,
}

/// A particular inline callback invocation, including evidence for its arguments.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CallbackInvocation {
    /// Which actual argument supplies the callback.
    pub selector: CallableParam,
    /// Where the callback is invoked in the wrapper.
    pub site: SourceLocation,
    /// Arguments of the enclosing function captured by the callback.
    pub forwarded: Vec<(String, String)>,
    /// Facts about the callback's own parameters, not the wrapper's.
    pub bindings: Vec<(String, bool)>,
}

/// Semantic call fact normalized through the adapter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemanticCall {
    /// Required parameter predicates in the enclosing function.
    pub conditions: Vec<(String, bool)>,
    /// Proven parameter predicates at the callee for this invocation.
    pub bindings: Vec<(String, bool)>,
    /// Callee parameter supplied by an unchanged caller parameter.
    pub forwarded: Vec<(String, String)>,
    /// Arguments explicitly set to a nonblocking sentinel such as zero.
    pub poll_arguments: Vec<CallableParam>,
    /// A socket receiver known to be nonblocking at this call.
    pub nonblocking_socket: bool,
    /// Filesystem definition selected by ty for a resolved external call.
    pub definition_path: Option<Utf8PathBuf>,
    /// Literal explanation on a Strato annotation.
    pub reason: Option<String>,
    /// Operation determined by the Python AST.
    pub kind: SemanticCallKind,
    /// Enclosing declaration qualified path, if any.
    pub enclosing_qualified_name: Option<String>,
    /// Raw call expression.
    pub expression: String,
    /// Resolved call target.
    pub target: SemanticTarget,
    /// First-party target module, when known.
    pub module_name: Option<String>,
    /// Explicit non-None arguments and their callable targets, when resolved.
    pub arguments: Vec<(CallableParam, SemanticTarget)>,
    /// Parameters invoked inline by the resolved implementation.
    pub invoked: Vec<CallbackInvocation>,
    /// Explicit annotation argument selector.
    pub callable_param: Option<CallableParam>,
    /// Recognized `to_thread` for this Python target.
    pub is_to_thread: bool,
    /// Whether this call is the event-loop executor escape hatch.
    pub is_event_loop_run_in_executor: bool,
    /// Source location.
    pub location: SourceLocation,
}

/// Adapter-normalized semantic target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SemanticTarget {
    /// A first-party definition key.
    FirstPartyDefinition(String),
    /// One or more external qualified names.
    ExternalQualifiedNames(BTreeSet<String>),
    /// Unknown or unresolved target.
    Unknown,
}

/// Normalized AST operation.
pub use strato_ty_adapter::targets::AdapterCallKind as SemanticCallKind;

/// Build the unique identity of a declaration, separate from its display name.
#[must_use]
pub fn definition_key(path: &camino::Utf8Path, function: &FunctionSyntax) -> String {
    if function.name.starts_with("<lambda>") {
        format!("{path}:{}", function.qualified_name)
    } else {
        format!(
            "{path}:{}@{}",
            function.qualified_name, function.location.start
        )
    }
}

/// Drop only the final source-position discriminator from a qualified name.
#[must_use]
pub fn display_qualified_name(qualified: &str) -> String {
    qualified
        .rsplit_once('@')
        .filter(|(prefix, suffix)| !prefix.ends_with("<lambda>") && suffix.parse::<u32>().is_ok())
        .map_or(qualified, |(name, _)| name)
        .to_owned()
}
