//! Phase 2 parse integration through the adapter boundary.

use std::collections::BTreeMap;

use camino::Utf8PathBuf;
use strato_cache::{
    CacheArtifact, CacheArtifactKind, CacheManifest, CacheStorage, CachedFileResult, StorageKey,
};
use strato_ty_adapter::{
    facade::{FacadeError, StratoTyFacade},
    project::StratoProject,
    targets as adapter,
};
use thiserror::Error;

use crate::{
    STRATO_VERSION,
    types::{
        AnalysisWarning, CallSiteSyntax, ClassSyntax, ContextSyntax, FileKind, FileManifest,
        FileSyntax, FunctionSyntax, ImportSyntax, SourceLocation,
    },
};

const CACHE_FORMAT_VERSION: u32 = 5;

/// Output from Phase 2 parsing.
pub struct ParsedProject {
    /// Facade initialized from discovery output and reused by semantics.
    pub facade: StratoTyFacade,
    /// Deterministic syntax facts by normalized path.
    pub syntax_by_path: BTreeMap<Utf8PathBuf, FileSyntax>,
    /// Recoverable parse warnings.
    pub warnings: Vec<AnalysisWarning>,
}

/// Fatal parse setup errors.
#[derive(Debug, Error)]
pub enum ParseError {
    /// Adapter project setup failed before file-level recovery was possible.
    #[error(transparent)]
    Adapter(#[from] FacadeError),
    /// Cache storage failed.
    #[error(transparent)]
    Cache(#[from] strato_cache::StorageError),
}

/// Initialize the adapter from discovery output and extract Strato-owned syntax facts.
pub fn parse_project(manifest: &FileManifest) -> Result<ParsedProject, ParseError> {
    parse_for_check(manifest, false)
}

pub(crate) fn parse_for_check(
    manifest: &FileManifest,
    grouped: bool,
) -> Result<ParsedProject, ParseError> {
    parse_project_inner(manifest, None, None, grouped)
}

/// Initialize the adapter and reuse cached Strato-owned syntax facts when valid.
pub fn parse_project_with_cache(manifest: &FileManifest) -> Result<ParsedProject, ParseError> {
    let storage = CacheStorage::new(manifest.config.cache_dir.clone());
    parse_project_inner(manifest, Some(&storage), None, false)
}

pub(crate) fn resume(
    manifest: &FileManifest,
    previous: Option<StratoProject>,
    prior: Option<crate::CheckInputs>,
    grouped: bool,
) -> Result<ParsedProject, ParseError> {
    let storage = manifest
        .config
        .cache_enabled
        .then(|| CacheStorage::new(manifest.config.cache_dir.clone()));
    if let Some(store) = &storage {
        store.initialize()?;
    }
    parse_project_inner(
        manifest,
        storage.as_ref(),
        Some(Session { previous, prior }),
        grouped,
    )
}

struct Session {
    previous: Option<StratoProject>,
    prior: Option<crate::CheckInputs>,
}

fn initialize(
    manifest: &FileManifest,
    session: &mut Option<Session>,
    compatible: bool,
) -> Result<StratoProject, ParseError> {
    let root = manifest.config.root.as_std_path();
    let sources = manifest
        .files
        .iter()
        .map(|file| (file.path.clone(), file.source.clone()))
        .collect();
    let stubs = &manifest.config.stub_paths;
    let version = &manifest.config.python_version;

    let project = if let Some(state) = session {
        // A cleared or incompatible explicit cache forces a cold check.
        let previous = state.previous.take().filter(|_| compatible);
        StratoProject::resume(
            previous,
            root,
            &sources,
            &manifest.source_roots,
            stubs,
            version,
        )?
    } else {
        StratoProject::from_snapshot(root, sources, &manifest.source_roots, stubs, version)?
    };
    Ok(project)
}

fn parse_project_inner(
    manifest: &FileManifest,
    storage: Option<&CacheStorage>,
    session: Option<Session>,
    grouped: bool,
) -> Result<ParsedProject, ParseError> {
    let cache = storage
        .map(|store| SyntaxCache::open(store, manifest))
        .transpose()?;
    let mut session = session;
    let project = initialize(
        manifest,
        &mut session,
        cache.as_ref().is_none_or(|cache| cache.previous.is_some()),
    )?;
    let prior_inputs = session.and_then(|s| s.prior);
    let mut facade = StratoTyFacade::new(project);
    crate::overrides::configure_base_context_managers(&mut facade);
    let mut prior = prior_inputs.filter(|p| {
        p.syntax.is_some()
            && facade.has_prior_collection()
            && p.manifest.config.cache_enabled == manifest.config.cache_enabled
            && (!p.options.group_by_site || grouped)
    });
    let mut syntax_by_path = BTreeMap::new();
    let mut warnings = Vec::new();

    // The same tracked project plus exact source and kind equality prove a
    // clean parse is still clean. Explicit cache entries must still be checked.
    let mut reusable = prior
        .as_mut()
        .and_then(|p| p.syntax.take())
        .unwrap_or_default();
    for result in facade.map_files(|facade, file| {
        let path = utf8_path(file.path());
        let i = file.id().index();
        let clean = prior.as_ref().is_some_and(|p| {
            p.manifest
                .files
                .get(i)
                .is_some_and(|old| old.path == path && manifest.files.get(i) == Some(old))
        });
        let syntax = if let Some(cache) = &cache {
            cache.get_or_extract(facade, file, &path)?
        } else if clean {
            return Ok((path, None));
        } else {
            facade
                .syntax_for_check(file.id(), !grouped)
                .map(convert_file_syntax)
        };
        let errors = if clean {
            Ok(vec![])
        } else {
            facade.syntax_errors_in_file(file.id())
        };
        Ok::<_, ParseError>((path, Some((syntax, errors))))
    }) {
        let (path, parsed) = result?;
        let Some((syntax, errors)) = parsed else {
            let syntax = reusable.remove(&path).expect("clean project file");
            syntax_by_path.insert(path, syntax);
            continue;
        };
        match errors {
            Ok(errors) => {
                warnings.extend(
                    errors
                        .into_iter()
                        .map(|error| AnalysisWarning::SyntaxError {
                            path: path.clone(),
                            error,
                        }),
                );
            }
            Err(error) => warnings.push(AnalysisWarning::Adapter {
                path: Some(path.clone()),
                error: error.to_string(),
            }),
        }
        match syntax {
            Ok(syntax) => {
                syntax_by_path.insert(path, syntax);
            }
            Err(error) => warnings.push(AnalysisWarning::Adapter {
                path: Some(path),
                error: error.to_string(),
            }),
        }
    }
    if let Some(cache) = cache
        && cache.previous.as_ref() != Some(&cache.next)
    {
        cache.storage.write_manifest(&cache.next)?;
    }

    Ok(ParsedProject {
        facade,
        syntax_by_path,
        warnings,
    })
}

// Explicit cache users expect missing entries to be repaired and storage
// errors to be reported. Leave both cases to the ordinary parser.
pub(crate) fn cache_complete(facade: &StratoTyFacade, manifest: &FileManifest) -> bool {
    let storage = CacheStorage::new(manifest.config.cache_dir.clone());
    let Ok(cache) = SyntaxCache::open(&storage, manifest) else {
        return false;
    };
    cache.previous.as_ref()==Some(&cache.next) && facade.map_files(|_,file|{
        let path=utf8_path(file.path());
        let key=StorageKey::new(CacheArtifactKind::Syntax,path.as_str());
        cache.next.entries.get(&key).is_some_and(|hash| matches!(
            storage.read(&key),Ok(Some(CacheArtifact::Syntax(cached)))
            if cached.content_hash == *hash && cached.syntax.path == path && (cached.syntax.kind==FileKind::Stub)==file.is_stub()
        ))
    }).into_iter().all(std::convert::identity)
}

struct SyntaxCache<'a> {
    storage: &'a CacheStorage,
    previous: Option<CacheManifest>,
    next: CacheManifest,
}

impl<'a> SyntaxCache<'a> {
    fn open(storage: &'a CacheStorage, manifest: &FileManifest) -> Result<Self, ParseError> {
        // The artifacts contain syntax only. Reporting, rule and gate settings
        // cannot change the parser's output.
        let config_hash = strato_cache::sha256_hex(manifest.config.python_version.as_bytes());
        let previous = storage.read_manifest()?.filter(|manifest| {
            manifest.is_compatible(CACHE_FORMAT_VERSION, STRATO_VERSION, &config_hash)
        });
        let mut next =
            CacheManifest::with_metadata(CACHE_FORMAT_VERSION, STRATO_VERSION, config_hash);
        for file in &manifest.files {
            if file.content_hash.len() == 64
                && file.content_hash.bytes().all(|b| b.is_ascii_hexdigit())
            {
                next.record(
                    StorageKey::new(CacheArtifactKind::Syntax, file.path.to_string()),
                    &file.content_hash,
                );
            }
        }
        Ok(Self {
            storage,
            previous,
            next,
        })
    }

    fn get_or_extract(
        &self,
        facade: &StratoTyFacade,
        file: &adapter::FileInfo,
        path: &camino::Utf8Path,
    ) -> Result<Result<FileSyntax, FacadeError>, ParseError> {
        let key = StorageKey::new(CacheArtifactKind::Syntax, path.as_str());
        let Some(hash) = self.next.entries.get(&key) else {
            // Never read or publish an entry for which discovery lacks a hash.
            return Ok(facade.syntax_in_file(file.id()).map(convert_file_syntax));
        };
        if self.previous.as_ref().and_then(|m| m.entries.get(&key)) == Some(hash)
            && let Some(CacheArtifact::Syntax(cached)) = self.storage.read(&key)?
            && cached.content_hash == *hash
            && cached.syntax.path == path
            && (cached.syntax.kind == FileKind::Stub) == file.is_stub()
        {
            return Ok(Ok(cached.syntax));
        }

        let syntax = match facade.syntax_in_file(file.id()) {
            Ok(data) => convert_file_syntax(data),
            Err(error) => return Ok(Err(error)),
        };
        let artifact = CacheArtifact::Syntax(CachedFileResult {
            content_hash: hash.clone(),
            raw_decorators: raw_decorators(&syntax),
            syntax,
        });
        self.storage.write(&key, &artifact)?;
        let CacheArtifact::Syntax(cached) = artifact else {
            unreachable!()
        };
        Ok(Ok(cached.syntax))
    }
}

pub(crate) fn convert_file_syntax(syntax: adapter::AdapterFileSyntax) -> FileSyntax {
    FileSyntax {
        path: utf8_path(&syntax.path),
        context: Box::new(ContextSyntax {
            imports: syntax.context.imports,
            bindings: syntax.context.bindings,
            decorators: syntax.context.decorators,
            callbacks: syntax.context.callbacks,
            repeated: syntax
                .context
                .repeated
                .into_iter()
                .map(|(owner, ranges)| (owner, ranges.into_iter().map(convert_location).collect()))
                .collect(),
        }),
        kind: if syntax.is_stub {
            FileKind::Stub
        } else {
            FileKind::Source
        },
        functions: syntax.functions.into_iter().map(convert_function).collect(),
        classes: syntax.classes.into_iter().map(convert_class).collect(),
        imports: syntax.imports.into_iter().map(convert_import).collect(),
        call_sites: syntax
            .call_sites
            .into_iter()
            .map(convert_call_site)
            .collect(),
    }
}

fn raw_decorators(syntax: &FileSyntax) -> Vec<strato_cache::DecoratorSyntax> {
    let mut decorators = Vec::new();
    decorators.extend(syntax.functions.iter().flat_map(|function| {
        function
            .decorators
            .iter()
            .map(|decorator| strato_cache::DecoratorSyntax {
                target: function.qualified_name.clone(),
                expression: decorator.clone(),
            })
    }));
    decorators.extend(syntax.classes.iter().flat_map(|class| {
        class
            .decorators
            .iter()
            .map(|decorator| strato_cache::DecoratorSyntax {
                target: class.qualified_name.clone(),
                expression: decorator.clone(),
            })
    }));
    decorators
}

fn convert_function(function: adapter::AdapterFunctionSyntax) -> FunctionSyntax {
    FunctionSyntax {
        name: function.name,
        qualified_name: function.qualified_name,
        is_async: function.is_async,
        decorators: function.decorators,
        location: convert_location(function.location),
    }
}

fn convert_class(class: adapter::AdapterClassSyntax) -> ClassSyntax {
    ClassSyntax {
        name: class.name,
        qualified_name: class.qualified_name,
        bases: class.bases,
        decorators: class.decorators,
        location: convert_location(class.location),
    }
}

fn convert_import(import: adapter::AdapterImportSyntax) -> ImportSyntax {
    ImportSyntax {
        module: import.module,
        name: import.name,
        alias: import.alias,
        level: import.level,
        location: convert_location(import.location),
    }
}

fn convert_call_site(call: adapter::AdapterCallSiteSyntax) -> CallSiteSyntax {
    CallSiteSyntax {
        enclosing_qualified_name: call.enclosing_qualified_name,
        expression: call.expression,
        location: convert_location(call.location),
    }
}

pub(crate) fn convert_location(location: adapter::SourceLocation) -> SourceLocation {
    SourceLocation {
        start: location.start,
        end: location.end,
    }
}

pub(crate) fn utf8_path(path: &std::path::Path) -> Utf8PathBuf {
    Utf8PathBuf::from_path_buf(path.to_path_buf()).expect("adapter paths are valid UTF-8")
}
