//! Rank review candidates from already filtered paths, never changing gate counts.
use serde::Serialize;
use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet},
};
use strato_core::{
    context::{EntryKind, ExecutionContext},
    propagator::SourceContext,
    reporter::{Diagnostic, ReportLocation},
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

/// A candidate groups related operations in one definition. It is not a
/// promise that changing one line would remove every reported path.
#[derive(Serialize)]
pub(super) struct Candidate<'a> {
    pub function: &'a str,
    pub category: BlockingCategory,
    pub example: &'a ReportLocation,
    pub context: ExecutionContext,
    pub paths: usize,
    pub sites: usize,
    pub application_paths: usize,
    pub operations: BTreeSet<&'a str>,
    pub guidance: &'a str,
    #[serde(skip)]
    pub diagnostic: &'a Diagnostic,
}

fn priority(context: ExecutionContext) -> u8 {
    match (context.source, context.entry) {
        (SourceContext::Test, _) => 0,
        (SourceContext::Example, _) => 1,
        (_, EntryKind::Startup | EntryKind::Shutdown | EntryKind::LazyInit) => 2,
        (_, EntryKind::Route | EntryKind::Message | EntryKind::Worker | EntryKind::Background) => 5,
        (_, EntryKind::Connection) => 4,
        _ if context.repeated => 4,
        _ => 3,
    }
}

fn guidance(d: &Diagnostic) -> &str {
    if matches!(
        d.context.entry,
        EntryKind::Startup | EntryKind::Shutdown | EntryKind::LazyInit
    ) {
        return "Verify when initialization or teardown runs and whether it overlaps active requests.";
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

impl<'a> Summary<'a> {
    pub fn new(diagnostics: &'a [Diagnostic]) -> Self {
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
            let (Some(operation), Some(owner)) = (frames.next(), frames.next()) else {
                continue;
            };
            let key = (
                &d.terminal_location.file,
                owner.line,
                &owner.function,
                d.category,
            );
            let (candidate, locations) = groups.entry(key).or_insert_with(|| {
                (
                    Candidate {
                        function: &owner.function,
                        category: d.category,
                        example: &d.terminal_location,
                        paths: 0,
                        sites: 0,
                        application_paths: 0,
                        operations: BTreeSet::new(),
                        context: d.context,
                        guidance: guidance(d),
                        diagnostic: d,
                    },
                    BTreeSet::new(),
                )
            });
            candidate.operations.insert(&operation.function);
            candidate.sites += usize::from(locations.insert(site(d)));
            candidate.paths += n;
            if origin == SourceContext::Application {
                candidate.application_paths += n;
            }
            let rank = |ctx: ExecutionContext| (priority(ctx), ctx.repeated);
            if rank(d.context) > rank(candidate.context) {
                candidate.example = &d.terminal_location;
                candidate.context = d.context;
                candidate.guidance = guidance(d);
                candidate.diagnostic = d;
            }
        }
        let mut candidates: Vec<_> = groups.into_values().map(|(c, _)| c).collect();
        // Stable sort preserves file/definition order for ties. Test volume
        // never inflates the rank of an application caller.
        candidates.sort_by_key(|c| {
            Reverse((
                priority(c.context),
                c.context.repeated,
                matches!(
                    c.category,
                    BlockingCategory::DatabaseIo
                        | BlockingCategory::NetworkIo
                        | BlockingCategory::Subprocess
                        | BlockingCategory::Sleep
                        | BlockingCategory::UserInput
                ),
                c.application_paths,
                c.sites,
            ))
        });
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
