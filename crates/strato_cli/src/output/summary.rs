//! Rank review candidates from already filtered paths, never changing gate counts.
use serde::Serialize;
use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet},
};
use strato_core::{
    context::{EntryKind, ExecutionContext},
    impact::Projections,
    propagator::SourceContext,
    reporter::{Confidence, ConfidenceLevel, Diagnostic, ReportChainLink, ReportLocation},
    types::BlockingCategory,
};

#[derive(Serialize)]
pub(super) struct Summary<'a> {
    pub paths: usize,
    pub sites: usize,
    pub origins: BTreeMap<SourceContext, Counts>,
    pub candidates: Vec<Candidate<'a>>,
}

#[derive(Default, Serialize)]
pub(super) struct Counts {
    pub paths: usize,
    pub sites: usize,
}

/// A candidate groups operations behind a common synchronous boundary. It is not a
/// promise that changing one line would remove every reported path.
#[derive(Serialize)]
pub(super) struct Candidate<'a> {
    #[serde(skip)]
    pub owner: &'a ReportChainLink,
    pub function: &'a str,
    pub category: BlockingCategory,
    pub categories: BTreeSet<BlockingCategory>,
    pub entry: &'a ReportChainLink,
    pub confidence: Confidence,
    pub rationale: &'static str,
    pub example: &'a ReportLocation,
    pub context: ExecutionContext,
    pub paths: usize,
    pub sites: usize,
    pub application_paths: usize,
    pub operations: BTreeSet<&'a str>,
    pub guidance: &'a str,
    #[serde(skip)]
    pub diagnostic: &'a Diagnostic,
    /// Only the interactive review needs to navigate beyond the representative.
    #[serde(skip)]
    pub members: Vec<&'a Diagnostic>,
}

// Ordering represents inspection priority, never an estimate of elapsed time.
// A large number of paths in tests must not raise an application candidate.
fn priority(d: &Diagnostic) -> (u8, ConfidenceLevel, u8, bool, Reverse<usize>) {
    let ctx = d.context;
    let exposure = match (ctx.source, ctx.entry) {
        (SourceContext::Test, _) => 0,
        (SourceContext::Example, _) => 1,
        (_, EntryKind::Startup | EntryKind::Shutdown | EntryKind::LazyInit) => 2,
        _ if ctx.cached => 2,
        (_, EntryKind::Route | EntryKind::Message | EntryKind::Worker | EntryKind::Background) => 5,
        (_, EntryKind::Connection) => 3,
        _ => 4,
    };
    let operation = d.chain.last().map_or("", |c| c.function.as_str());
    let cost = match d.category {
        BlockingCategory::Sleep
        | BlockingCategory::NetworkIo
        | BlockingCategory::DatabaseIo
        | BlockingCategory::Subprocess
        | BlockingCategory::UserInput => 3,
        BlockingCategory::FileIo
            if matches!(
                operation.rsplit('.').next(),
                Some(
                    "stat"
                        | "fstat"
                        | "lstat"
                        | "exists"
                        | "isdir"
                        | "isfile"
                        | "is_dir"
                        | "is_file"
                )
            ) =>
        {
            0
        }
        BlockingCategory::FileIo => 2,
        BlockingCategory::Other => 1,
    };

    (
        exposure,
        d.confidence.level,
        cost,
        ctx.repeated && !ctx.cached,
        Reverse(d.chain.len()),
    )
}

fn rationale(d: &Diagnostic) -> &'static str {
    match (d.context.source, d.context.entry) {
        (SourceContext::Test | SourceContext::Example, _) => {
            "Check whether application code also uses this path."
        }
        _ if d.context.cached => "Measure cold calls separately from cache hits.",
        (_, EntryKind::Startup | EntryKind::Shutdown | EntryKind::LazyInit) => {
            "Initialization or teardown may run infrequently."
        }
        (_, EntryKind::Route | EntryKind::Message) => {
            "Other requests or messages can wait behind this handler."
        }
        (_, EntryKind::Worker | EntryKind::Background) => {
            "An inline wait can delay other work on this loop."
        }
        (_, EntryKind::Connection) => "Check how often connections are established or retried.",
        _ if d.context.repeated => "The loop can multiply the cost of an individual call.",
        _ => "Verify how often this entry runs under load.",
    }
}

fn guidance(d: &Diagnostic) -> &str {
    let operation = d.chain.last().map_or("", |c| c.function.as_str());
    if operation.starts_with("sqlalchemy.") || operation.starts_with("sqlmodel.") {
        return "Use an async session and driver, or create, use and close the synchronous session in one worker. Return plain data.";
    }
    if operation.starts_with("django.db.") {
        return "Use the async queryset API where available. Keep transactions together in a thread-sensitive sync_to_async helper.";
    }
    if d.category == BlockingCategory::FileIo {
        match d.context.framework {
            Some("fastapi" | "starlette") if d.context.entry == EntryKind::Route => {
                return "For a wholly synchronous endpoint use def. Otherwise await run_in_threadpool with the synchronous helper and its arguments.";
            }
            Some("django") => {
                return "Wrap the complete file operation with sync_to_async. Preserve thread affinity for request-bound resources.";
            }
            Some("aiohttp" | "discord.py") => {
                return "Offload file work as one unit with asyncio.to_thread. Keep response handling and client calls on the event loop.";
            }
            _ => {}
        }
    }
    match d.category {
        BlockingCategory::DatabaseIo => {
            "Use an async driver or isolate the entire transaction. Preserve connection ownership."
        }
        BlockingCategory::Subprocess => {
            "Use asyncio subprocess APIs for both launch and completion. Handle cancellation."
        }
        BlockingCategory::FileIo
            if d.chain
                .last()
                .is_some_and(|op| op.function.starts_with("ssl.SSLContext.")) =>
        {
            &d.help
        }
        BlockingCategory::FileIo if d.context.repeated => {
            "Batch repeated I/O or move the file's complete lifecycle to a worker."
        }
        BlockingCategory::FileIo
            if d.chain.last().is_some_and(|op| {
                matches!(
                    op.function.as_str(),
                    "builtins.open" | "io.open" | "pathlib.Path.open"
                )
            }) =>
        {
            "Keep open, I/O and close together. Check stream ownership before offloading."
        }
        BlockingCategory::NetworkIo => "Use an async client and reuse connections where possible.",
        BlockingCategory::UserInput => "Read interactive input outside the event loop.",
        _ => &d.help,
    }
}

type Site<'a> = (&'a str, usize, usize);
fn site(d: &Diagnostic) -> Site<'_> {
    let location = &d.terminal_location;
    (&location.file, location.line, location.column)
}

// Select an outer helper only if all callers of a leaf pass through
// that helper. Otherwise fixing the leaf itself covers more callers.
// The reporter records disagreement hidden by a collapsed group.
fn common_helpers(
    diagnostics: &[Diagnostic],
) -> BTreeMap<&ReportChainLink, Option<&ReportChainLink>> {
    let mut result = BTreeMap::new();
    for d in diagnostics {
        let [frames @ .., leaf, _] = d.chain.as_slice() else {
            continue;
        };
        let owner = d
            .shared_boundary
            .then(|| frames.iter().find(|link| !link.is_async).unwrap_or(leaf));
        let current = result.entry(leaf).or_insert(owner);
        if *current != owner {
            *current = None;
        }
    }
    result
}

impl<'a> Summary<'a> {
    pub fn visible(&self) -> impl Iterator<Item = &Candidate<'a>> {
        let has_application = self.origins.contains_key(&SourceContext::Application);
        self.candidates
            .iter()
            .filter(move |c| !has_application || c.application_paths > 0)
    }

    pub fn ranked(&self, projections: &Projections) -> Vec<&Candidate<'a>> {
        let mut candidates: Vec<_> = self.visible().collect();
        if projections.is_empty() {
            return candidates;
        }
        // Rank helpers against one another. A direct call has no simulation,
        // so keep its review priority relative to fixes that clear no entries.
        let mut helpers: Vec<_> = candidates
            .iter()
            .copied()
            .filter(|c| projections.contains_key(c.owner))
            .collect();
        helpers.sort_by_key(|c| {
            let p = &projections[c.owner];
            Reverse((p.cleared, p.affected, p.removed))
        });
        for (slot, helper) in candidates
            .iter_mut()
            .filter(|c| projections.contains_key(c.owner))
            .zip(helpers)
        {
            *slot = helper;
        }
        candidates
            .sort_by_key(|c| Reverse(projections.get(c.owner).is_some_and(|p| p.cleared > 0)));
        candidates
    }

    pub fn new(diagnostics: &'a [Diagnostic]) -> Self {
        Self::build(diagnostics, false)
    }

    pub fn for_review(diagnostics: &'a [Diagnostic]) -> Self {
        Self::build(diagnostics, true)
    }

    fn build(diagnostics: &'a [Diagnostic], keep_members: bool) -> Self {
        let owners = common_helpers(diagnostics);
        let mut sites = BTreeSet::new();
        let mut origins = BTreeMap::<_, Counts>::new();
        let mut origin_sites = BTreeSet::new();
        let mut groups = BTreeMap::new();
        let mut paths = 0;
        for d in diagnostics {
            let n = 1 + d.additional_paths.map_or(0, std::num::NonZeroUsize::get);
            paths += n;
            sites.insert(site(d));
            let origin = d.context.source;
            let counts = origins.entry(origin).or_default();
            counts.paths += n;
            counts.sites += usize::from(origin_sites.insert((origin, site(d))));
            let mut frames = d.chain.iter().rev();
            let (Some(operation), Some(terminal_owner)) = (frames.next(), frames.next()) else {
                continue;
            };
            // A synchronous helper can own a single offload even when it
            // delegates to several leaf functions. Direct async calls of
            // different kinds still require separate migrations.
            let owner = owners[terminal_owner].unwrap_or(terminal_owner);
            let key = (
                owner.file.as_deref(),
                owner.line,
                &owner.function,
                owner.is_async.then_some(d.category),
            );
            let (candidate, locations) = groups.entry(key).or_insert_with(|| {
                (
                    Candidate {
                        owner,
                        function: &owner.function,
                        category: d.category,
                        categories: BTreeSet::new(),
                        entry: &d.chain[0],
                        confidence: d.confidence,
                        rationale: rationale(d),
                        example: &d.terminal_location,
                        paths: 0,
                        sites: 0,
                        application_paths: 0,
                        operations: BTreeSet::new(),
                        context: d.context,
                        guidance: guidance(d),
                        diagnostic: d,
                        members: Vec::new(),
                    },
                    BTreeSet::new(),
                )
            });
            if keep_members {
                candidate.members.push(d);
            }
            candidate.categories.insert(d.category);
            candidate.operations.insert(&operation.function);
            candidate.sites += usize::from(locations.insert(site(d)));
            candidate.paths += n;
            if origin == SourceContext::Application {
                candidate.application_paths += n;
            }
            if priority(d) > priority(candidate.diagnostic) {
                candidate.confidence = d.confidence;
                candidate.entry = &d.chain[0];
                candidate.category = d.category;
                candidate.rationale = rationale(d);
                candidate.example = &d.terminal_location;
                candidate.context = d.context;
                candidate.guidance = guidance(d);
                candidate.diagnostic = d;
            }
        }
        let mut candidates: Vec<_> = groups.into_values().map(|(c, _)| c).collect();
        // Stable sort preserves file/definition order for ties. Test volume
        // never inflates the rank of an application caller.
        for candidate in &mut candidates {
            if candidate.categories.len() > 1 {
                candidate.guidance = "Review the whole synchronous helper as one unit. Preserve session and stream ownership and keep event-loop objects on the loop.";
            }
        }
        candidates.sort_by_key(|c| Reverse((priority(c.diagnostic), c.application_paths, c.sites)));
        Self {
            paths,
            sites: sites.len(),
            origins,
            candidates,
        }
    }
}

pub(super) fn role(ctx: ExecutionContext) -> &'static str {
    match ctx.source {
        SourceContext::Test => "test",
        SourceContext::Example => "example",
        SourceContext::Application => match ctx.entry {
            EntryKind::Route => "route",
            EntryKind::Message => "message handler",
            EntryKind::Worker => "worker",
            EntryKind::Connection => "connection",
            EntryKind::Startup => "startup",
            EntryKind::Shutdown => "shutdown",
            EntryKind::LazyInit => "lazy initialization",
            EntryKind::Background => "background",
            _ => "application/library",
        },
    }
}
