//! Bounded, run-local analysis of Python files selected by the resolver.
//! No directory-wide Python source discovery or execution of package code.
use crate::{
    overrides::{installed, normalize},
    parser::{ParsedProject, convert_file_syntax},
    rules::Library,
    semantics::{self, convert_call},
    types::{
        AnalysisWarning, FileEntry, FileKind, FileManifest, SemanticCall, SemanticCallKind,
        SemanticFacts, SemanticTarget,
    },
};
use camino::{Utf8Path, Utf8PathBuf};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Condvar, Mutex, OnceLock},
    thread,
};
use strato_ty_adapter::{
    facade::{Enrollment, ProjectSemantics, StratoTyFacade},
    targets::{AdapterCallSemantic, ResolvedTarget},
};

const MAX_FILES: usize = 48;
const MAX_BYTES: u64 = 2 * 1024 * 1024;

#[derive(Default)]
pub(crate) struct Dependencies {
    pub inputs: Inputs,
    pub files: Vec<FileEntry>,
    pub loaded: BTreeSet<String>,
    pub skipped: BTreeMap<String, String>,
}

/// Filesystem decisions outside ty's own observation log. When package
/// rules are present we replay admission instead of caching policy decisions.
#[derive(Default)]
pub(crate) struct Inputs {
    files: Vec<(Utf8PathBuf, u64)>,
    rules: Vec<Utf8PathBuf>,
    bodies: Vec<(Utf8PathBuf, bool)>,
    retry: bool,
}

impl Inputs {
    pub fn valid(&self) -> bool {
        !self.retry
            && self.rules.iter().all(|p| !p.is_file())
            && self.bodies.iter().all(|(p, exists)| p.is_file() == *exists)
            && self.files.iter().all(|(p, len)| {
                p.canonicalize_utf8().is_ok_and(|resolved| resolved == *p)
                    && p.metadata().is_ok_and(|m| m.is_file() && m.len() == *len)
            })
    }
}

// Preserve explicit removals across public aliases even if we also load the
// implementation file to resolve a different helper in the same module.
fn modeled_api(call: &SemanticCall, manifest: &FileManifest) -> bool {
    let SemanticTarget::ExternalQualifiedNames(names) = &call.target else {
        return false;
    };
    modeled_names(names, manifest)
}

fn modeled_names(names: &BTreeSet<String>, manifest: &FileManifest) -> bool {
    let db = &manifest.blocking_database;
    names.iter().any(|name| {
        (db.matches_blocking_target(name) && !db.rules.contains_key(name))
            || manifest.config.blocking.remove.contains(name)
            || name.starts_with("strato.")
    })
}

fn dependency_candidate(
    call: &AdapterCallSemantic,
    roots: &[Utf8PathBuf],
    manifest: &FileManifest,
) -> Option<Utf8PathBuf> {
    let path = Utf8Path::from_path(call.definition_path.as_deref()?)?;
    if call.kind == SemanticCallKind::Annotation || !roots.iter().any(|r| path.starts_with(r)) {
        return None;
    }
    if let ResolvedTarget::ExternalQualifiedNames(names) = &call.target
        && modeled_names(names, manifest)
    {
        return None;
    }
    Some(path.to_owned())
}

fn package<'a>(roots: &[Utf8PathBuf], path: &'a Utf8Path) -> Option<(&'a str, &'a Utf8Path)> {
    let relative = roots.iter().find_map(|root| path.strip_prefix(root).ok())?;
    let first = relative.iter().next()?;
    Some((
        if relative.as_str() == first {
            relative.file_stem()?
        } else {
            first
        },
        relative,
    ))
}

fn warning(warnings: &mut Vec<AnalysisWarning>, message: String) {
    warnings.push(AnalysisWarning::LibraryOverride { message });
}

fn load_rules(
    inputs: &mut Inputs,
    module: &str,
    root: &Utf8Path,
    roots: &[Utf8PathBuf],
    manifest: &mut FileManifest,
    warnings: &mut Vec<AnalysisWarning>,
) {
    let file = root.join(module).join("_strato.toml");
    let mut libraries = Vec::new();
    let present = file.is_file();
    inputs.rules.push(file.clone());
    if present {
        inputs.retry = true;
        let result = std::fs::symlink_metadata(&file)
            .ok()
            .filter(|m| m.is_file() && m.len() <= 128 * 1024)
            .and_then(|_| std::fs::read_to_string(&file).ok())
            .ok_or_else(|| "unreadable, linked or oversized file".to_string())
            .and_then(|s| Library::parse(&s, false));
        match result {
            Ok(lib) => libraries.push((lib, "_strato.toml")),
            Err(e) => warning(warnings, format!("Ignored {module}/_strato.toml: {e}")),
        }
    }
    let owns = |name: &str| name.split('.').next() == Some(module);
    for lib in &manifest.config.blocking.libraries {
        if lib.rules.iter().any(|r| owns(&r.entry.name)) {
            libraries.push((lib.clone(), "project library file"));
        }
    }
    for (library, origin) in libraries {
        if library.rules.iter().any(|r| !owns(&r.entry.name)) {
            warning(
                warnings,
                format!("Ignored {origin} with rules outside {module}"),
            );
            continue;
        }
        if let Some(dist) = library.distribution {
            let name = normalize(&dist);
            let mut records = BTreeSet::new();
            let mut local = false;
            let mut valid = true;
            for dir in roots {
                let mut found = BTreeMap::new();
                if installed::scan_matching(dir.as_std_path(), &mut found, |d| d == name).is_err() {
                    valid = false;
                }
                if let Some(record) = found.remove(&name) {
                    local |= dir == root
                        && (normalize(module) == name || record.modules.contains(module));
                    valid &= !record.invalid;
                    for version in record.versions {
                        records.insert(version);
                    }
                }
            }
            if !local
                || !valid
                || records.len() != 1
                || !library
                    .version
                    .and_then(|v| v.parse().ok())
                    .is_some_and(|v: pep440_rs::Version| records.contains(&v))
            {
                warning(
                    warnings,
                    format!(
                        "Ignored {origin} for {dist} due to missing or incompatible distribution metadata"
                    ),
                );
                continue;
            }
        }
        let db = &mut manifest.blocking_database;
        for mut rule in library.rules {
            let name = &rule.entry.name;
            if db.matches_blocking_target(name) || manifest.config.blocking.remove.contains(name) {
                if db.rules.contains_key(name) {
                    warning(
                        warnings,
                        format!("Multiple rules for {name}. Keeping the higher priority rule."),
                    );
                }
                continue;
            }
            rule.entry.help = format!("{} [{module} {origin}]", rule.entry.help);
            db.configured_entries.insert(name.clone());
            rule.install(db);
        }
    }
}

impl Dependencies {
    fn admit(
        &mut self,
        path: &Utf8PathBuf,
        pending: &mut BTreeSet<Utf8PathBuf>,
        budget: u64,
        skip: impl Fn(&mut Self, &str),
    ) -> Option<u64> {
        let stub = path.extension() == Some("pyi");
        if stub {
            let body = path.with_extension("py");
            let exists = body.is_file();
            self.inputs.bodies.push((body.clone(), exists));
            if exists {
                pending.insert(body);
            } else {
                skip(self, "Stub without a Python implementation");
            }
        } else if path.extension() != Some("py") {
            skip(self, "No Python source");
            return None;
        }
        let Ok(metadata) = path.metadata() else {
            self.inputs.retry = true;
            skip(self, "Missing implementation");
            return None;
        };
        self.inputs.files.push((path.clone(), metadata.len()));
        if !metadata.is_file() || metadata.len() > budget || self.files.len() >= MAX_FILES {
            skip(self, "Dependency analysis budget reached");
            return None;
        }

        Some(metadata.len())
    }
}

fn prepare_batch(
    frontier: &mut Frontier,
    path: Utf8PathBuf,
    pending: &BTreeSet<Utf8PathBuf>,
    visited: &BTreeSet<Utf8PathBuf>,
    parsed: &ParsedProject,
    remaining: usize,
    mut bytes: u64,
) {
    let enrollment = &mut frontier.enrollment;
    if let Some(pool) = &frontier.prefetch {
        pool.queue.work.lock().unwrap().pending.remove(&path);
    }
    if !enrollment.needs_batch() || remaining < 2 {
        return;
    }
    // Predict the next ordered prefix using only already resolved files.
    // Actual admission revalidates every path, membership and budget.
    let mut batch = vec![path];
    let mut candidates = pending.clone();
    let mut seen = BTreeSet::from([batch[0].clone()]);
    while batch.len() < remaining.min(12) {
        if let Some(pool) = &frontier.prefetch
            && let Some(children) = pool
                .queue
                .work
                .lock()
                .unwrap()
                .children
                .get(batch.last().unwrap())
        {
            candidates.extend(children.iter().filter(|p| !seen.contains(*p)).cloned());
        }
        let Some(next) = candidates.pop_first() else {
            break;
        };
        if !seen.insert(next.clone())
            || visited.contains(&next)
            || parsed.syntax_by_path.contains_key(&next)
            || !matches!(next.extension(), Some("py" | "pyi"))
            || !next.canonicalize_utf8().is_ok_and(|p| p == next)
        {
            continue;
        }
        if let Ok(info) = next.metadata()
            && info.is_file()
            && info.len() <= bytes
        {
            bytes -= info.len();
            batch.push(next);
        }
    }
    enrollment.prepare(&batch);
}

pub(crate) struct Frontier {
    enrollment: Enrollment,
    prefetch: Option<Prefetch>,
}

// As project rows complete, overlap independent ty inference in their
// dependencies with the rest of first-party analysis. Never transfer a
// speculative row or its diagnostics into the admission loop. A scheduled
// path only populates membership-independent ty queries. The authoritative
// visitor will read those queries under the actual Salsa collection key.
struct Prefetch {
    queue: Arc<Queue>,
    workers: Vec<thread::JoinHandle<()>>,
}

struct Queue {
    work: Mutex<Work>,
    ready: Condvar,
    roots: Vec<Utf8PathBuf>,
    manifest: FileManifest,
}

struct Work {
    scheduled: BTreeSet<Utf8PathBuf>,
    children: BTreeMap<Utf8PathBuf, BTreeSet<Utf8PathBuf>>,
    pending: BTreeSet<Utf8PathBuf>,
    helpers: Vec<(Utf8PathBuf, usize, usize)>,
    bytes: u64,
    stop: bool,
}

impl Queue {
    fn submit(&self, path: Utf8PathBuf) {
        if !matches!(path.extension(), Some("py" | "pyi")) {
            return;
        }
        let mut work = self.work.lock().unwrap();
        if work.stop
            || work.scheduled.len() >= MAX_FILES
            || work.scheduled.contains(&path)
            || self
                .manifest
                .files
                .binary_search_by(|entry| entry.path.cmp(&path))
                .is_ok()
            || !path.canonicalize_utf8().is_ok_and(|p| p == path)
        {
            return;
        }
        if let Ok(info) = path.metadata()
            && info.is_file()
            && info.len() <= work.bytes
        {
            work.bytes -= info.len();
            work.scheduled.insert(path.clone());
            let parts = usize::try_from((info.len() / (18 * 1024)).min(4)).unwrap();
            work.helpers
                .extend((0..parts).map(|part| (path.clone(), part, parts)));
            work.pending.insert(path);
            self.ready.notify_all();
        }
    }

    fn next(&self) -> Option<(Utf8PathBuf, usize, usize)> {
        let mut work = self.work.lock().unwrap();
        while !work.stop {
            if let Some(path) = work.pending.pop_first() {
                return Some((path, 0, 0));
            }
            if let Some(task) = work.helpers.pop() {
                return Some(task);
            }
            work = self.ready.wait(work).unwrap();
        }
        None
    }

    fn run(&self, facade: &StratoTyFacade) {
        while let Some((path, part, parts)) = self.next() {
            let mut snapshot = facade.clone();
            let Ok((id, _)) = snapshot.include_dependency(&path) else {
                continue;
            };
            if parts > 0 {
                snapshot.prefetch_scopes(id, part, parts);
                continue;
            }
            if let Ok(row) = snapshot.semantic_facts_in_file(id) {
                let children: BTreeSet<_> = row
                    .calls
                    .iter()
                    .filter_map(|call| dependency_candidate(call, &self.roots, &self.manifest))
                    .collect();
                for child in &children {
                    self.submit(child.clone());
                }
                self.work.lock().unwrap().children.insert(path, children);
            }
        }
    }
}

impl Prefetch {
    fn start(facade: &StratoTyFacade, roots: &[Utf8PathBuf], manifest: &FileManifest) -> Self {
        let queue = Arc::new(Queue {
            work: Mutex::new(Work {
                scheduled: BTreeSet::new(),
                children: BTreeMap::new(),
                pending: BTreeSet::new(),
                helpers: Vec::new(),
                bytes: MAX_BYTES,
                stop: false,
            }),
            ready: Condvar::new(),
            roots: roots.to_vec(),
            manifest: manifest.clone(),
        });
        let threads = thread::available_parallelism()
            .map_or(1, usize::from)
            .min(12);
        let workers = (1..threads)
            .filter_map(|_| {
                let worker = Arc::clone(&queue);
                let db = facade.clone();
                thread::Builder::new()
                    .stack_size(16 * 1024 * 1024)
                    .spawn(move || worker.run(&db))
                    .ok()
            })
            .collect();
        Self { queue, workers }
    }
}

impl Drop for Prefetch {
    fn drop(&mut self) {
        self.queue.work.lock().unwrap().stop = true;
        self.queue.ready.notify_all();
        for handle in self.workers.drain(..) {
            let _ = handle.join();
        }
    }
}

pub(crate) fn begin(
    parsed: &ParsedProject,
    manifest: &FileManifest,
    roots: &[Utf8PathBuf],
) -> (ProjectSemantics, Frontier) {
    let pool = OnceLock::new();
    let (rows, enrollment) =
        parsed
            .facade
            .begin_enrollment_with(roots, |facade, calls: &[AdapterCallSemantic]| {
                for path in calls
                    .iter()
                    .filter_map(|call| dependency_candidate(call, roots, manifest))
                {
                    let prefetch = pool.get_or_init(|| Prefetch::start(facade, roots, manifest));
                    prefetch.queue.submit(path);
                }
            });
    (
        rows,
        Frontier {
            enrollment,
            prefetch: pool.into_inner(),
        },
    )
}

pub(crate) fn load(
    parsed: &mut ParsedProject,
    manifest: &mut FileManifest,
    mut initial: ProjectSemantics,
    roots: &[Utf8PathBuf],
    mut frontier: Frontier,
    warnings: &mut Vec<AnalysisWarning>,
) -> (SemanticFacts, Dependencies) {
    let mut deps = Dependencies::default();
    if roots.is_empty() {
        return (semantics::normalize(parsed, initial), deps);
    }
    // Use the dispatched project calls directly. Normalization would convert
    // every argument and target, only to replace them after admission.
    let mut pending: BTreeSet<_> = initial
        .iter()
        .filter_map(|(_, row)| row.as_ref().ok())
        .filter(|row| {
            Utf8Path::from_path(&row.path)
                .and_then(|path| parsed.syntax_by_path.get(path))
                .is_none_or(|syntax| syntax.kind != FileKind::Stub)
        })
        .flat_map(|row| &row.calls)
        .filter_map(|call| dependency_candidate(call, roots, manifest))
        .collect();
    let mut visited = BTreeSet::new();
    let mut packages = BTreeSet::new();
    let mut budget = MAX_BYTES;
    while let Some(path) = pending.pop_first() {
        if !visited.insert(path.clone()) || parsed.syntax_by_path.contains_key(&path) {
            continue;
        }
        let Some((module, relative)) = package(roots, &path) else {
            continue;
        };
        let Some(root) = roots.iter().find(|r| path.starts_with(r)) else {
            continue;
        };
        let label = relative.as_str().replace('\\', "/");
        let skip = |deps: &mut Dependencies, why: &str| {
            deps.skipped
                .insert(format!("site-packages/{label}"), why.into());
        };
        let canonical = path.canonicalize_utf8();
        if canonical.as_ref().ok() != Some(&path) {
            deps.inputs.retry = true;
        }
        if !canonical.is_ok_and(|p| p.starts_with(root)) {
            skip(&mut deps, "Outside resolver root");
            continue;
        }
        if packages.insert(module.to_owned()) {
            load_rules(&mut deps.inputs, module, root, roots, manifest, warnings);
        }
        let Some(size) = deps.admit(&path, &mut pending, budget, skip) else {
            continue;
        };
        prepare_batch(
            &mut frontier,
            path.clone(),
            &pending,
            &visited,
            parsed,
            MAX_FILES - deps.files.len(),
            budget - size,
        );
        budget -= size;
        let data = match frontier.enrollment.include(&path) {
            Ok(data) => data,
            Err(err) => {
                deps.inputs.retry = true;
                warning(warnings, format!("Skipped {label}: {err}"));
                skip(&mut deps, "Dependency analysis failed");
                continue;
            }
        };
        if !data.errors.is_empty() {
            warning(
                warnings,
                format!("Skipped {label} due to Python syntax errors"),
            );
            skip(&mut deps, "Syntax errors");
            continue;
        }
        pending.extend(
            data.calls
                .iter()
                .filter_map(|call| dependency_candidate(call, roots, manifest)),
        );
        let syntax = convert_file_syntax(data.syntax);
        deps.loaded.insert(label);
        deps.files.push(FileEntry {
            path: path.clone(),
            source: data.source.into(),
            content_hash: String::new(),
            kind: syntax.kind,
            is_first_party: false,
        });
        parsed.syntax_by_path.insert(path, syntax);
    }
    drop(frontier.prefetch);
    if deps.files.is_empty() {
        return (semantics::normalize(parsed, initial), deps);
    }
    let files = finish(frontier.enrollment, &mut initial, parsed, manifest);
    let mut facts = semantics::normalize(parsed, initial);
    finalize(&deps, parsed, &mut facts, manifest, warnings, files);
    (facts, deps)
}

// Preserve original coverage and modeled APIs. Release the other calls
// before allocating the final dispatch rows. Retain every call if the
// original file is missing syntax or the adapter has to retry its queries.
fn finish(
    enrollment: Enrollment,
    initial: &mut ProjectSemantics,
    parsed: &ParsedProject,
    manifest: &FileManifest,
) -> ProjectSemantics {
    enrollment.finish_with(|file| {
        let Some((_, Ok(row))) = initial.get_mut(file.id().index()) else {
            return;
        };
        let Some(syntax) =
            Utf8Path::from_path(file.path()).and_then(|path| parsed.syntax_by_path.get(path))
        else {
            return;
        };
        row.calls.retain(|call| {
            syntax.kind != FileKind::Stub
                && matches!(&call.target, ResolvedTarget::ExternalQualifiedNames(names)
                    if modeled_names(names, manifest))
        });
        row.calls.shrink_to_fit();
    })
}

fn finalize(
    deps: &Dependencies,
    parsed: &ParsedProject,
    facts: &mut SemanticFacts,
    manifest: &FileManifest,
    warnings: &mut Vec<AnalysisWarning>,
    files: ProjectSemantics,
) {
    // Finalize identities and cross-file dispatch with the complete run-local
    // set. Keep project coverage independent of dependency internals.
    let paths = deps
        .files
        .iter()
        .map(|file| file.path.clone())
        .collect::<BTreeSet<_>>();
    for (file, result) in files {
        let path = crate::parser::utf8_path(file.path());
        let Some(syntax) = parsed.syntax_by_path.get(&path) else {
            continue;
        };
        let semantic = match result {
            Ok(data) => data,
            Err(error) => {
                warnings.push(AnalysisWarning::Adapter {
                    path: Some(path),
                    error: error.to_string(),
                });
                continue;
            }
        };
        if let Some(module) = semantic.module_name {
            facts.module_names.insert(path.clone(), module);
        }
        let installed = paths.contains(&path);
        // Enrolling a helper from an already modeled module must not
        // replace the public API identity of another call in that module.
        let modeled = facts
            .calls_by_path
            .get(&path)
            .into_iter()
            .flatten()
            .filter(|call| modeled_api(call, manifest))
            .map(|call| (call.location, call))
            .collect::<BTreeMap<_, _>>();
        let calls = semantic
            .calls
            .into_iter()
            .map(convert_call)
            .map(|call| {
                if matches!(call.target, SemanticTarget::FirstPartyDefinition(_)) {
                    modeled
                        .get(&call.location)
                        .map_or(call, |previous| (*previous).clone())
                } else {
                    call
                }
            })
            .filter(|call| !installed || trusted_effect(call))
            .collect();
        if syntax.kind == FileKind::Stub {
            facts.stub_annotations.insert(path, calls);
        } else {
            facts.calls_by_path.insert(path, calls);
        }
    }
}

// Only project-controlled annotations can silence analysis.
fn trusted_effect(call: &SemanticCall) -> bool {
    if call.kind != SemanticCallKind::Annotation {
        return true;
    }
    let SemanticTarget::ExternalQualifiedNames(names) = &call.target else {
        return true;
    };
    !names.iter().any(|name| {
        matches!(
            name.as_str(),
            "strato.non_blocking"
                | "strato._annotations.non_blocking"
                | "strato.unblocker"
                | "strato._annotations.unblocker"
        )
    })
}
