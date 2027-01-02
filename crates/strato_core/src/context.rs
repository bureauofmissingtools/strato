//! Execution context of a reported path. Syntax evidence never adds graph edges.
use crate::{
    graph::{CallGraph, EdgeKind},
    propagator::{ChainLink, SourceContext},
    reporter::relative_path,
    types::{
        FileKind, FileSyntax, SemanticCall, SemanticFacts, SemanticTarget, SourceLocation,
        definition_key,
    },
};
use camino::{Utf8Path, Utf8PathBuf};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

/// Entry role, falling back to lifecycle hints along the path.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EntryKind {
    /// No explicit entry role.
    #[default]
    Unknown,
    /// HTTP request handler.
    Route,
    /// Message or event listener.
    Message,
    /// Scheduled background work.
    Background,
    /// Application startup.
    Startup,
    /// Application shutdown.
    Shutdown,
    /// Connection establishment.
    Connection,
    /// Queue worker task.
    Worker,
    /// Deferred initialization.
    LazyInit,
    /// Test code.
    Test,
    /// Example code.
    Example,
}

/// Context of one entry-to-operation path.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct ExecutionContext {
    /// Source category of the entry file.
    pub source: SourceContext,
    /// Entry role or downstream lifecycle hint.
    pub entry: EntryKind,
    /// Framework identified by its imports and registration syntax.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub framework: Option<&'static str>,
    /// A downstream cache or module import may avoid this work on subsequent calls.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub cached: bool,
    /// A call on this path occurs in a loop or comprehension.
    pub repeated: bool,
}

type Role = (EntryKind, Option<&'static str>);

pub(crate) fn framework_entries(syntax: &FileSyntax) -> BTreeSet<u32> {
    roles(syntax)
        .into_iter()
        .filter_map(|(offset, (_, framework))| framework.map(|_| offset))
        .collect()
}

// Home Assistant dispatches its native async integrations on the application
// loop. Only enable that contract in a source checkout whose bootstrap
// actually registers the frame helper. External callers remain independent.
pub(crate) fn index_loop_entries(
    graph: &mut CallGraph,
    syntax: &BTreeMap<Utf8PathBuf, FileSyntax>,
    facts: &SemanticFacts,
) {
    let Some((bootstrap, _)) = facts
        .module_names
        .iter()
        .find(|(_, name)| *name == "homeassistant.bootstrap")
    else {
        return;
    };
    let Some(root) = bootstrap.parent() else {
        return;
    };
    let installed = facts.calls_by_path.get(bootstrap).is_some_and(|calls| {
        calls.iter().any(|call| {
            let SemanticTarget::FirstPartyDefinition(key) = &call.target else {
                return false;
            };
            call.module_name.as_deref() == Some("homeassistant.helpers.frame")
                && graph
                    .node_id(key)
                    .is_some_and(|id| graph.nodes()[id.0].qualified_name == "async_setup")
        })
    });
    for (path, module) in &facts.module_names {
        let Ok(relative) = path.strip_prefix(root) else {
            continue;
        };
        if !module.starts_with("homeassistant.")
            || SourceContext::from_path(relative.as_str()) != SourceContext::Application
        {
            continue;
        }
        // An integration starting its own loop has no single proven
        // owner. The framework runner and its CLI instead create the
        // application on the loop they start.
        let private_loop = module != "homeassistant.runner"
            && !module.starts_with("homeassistant.scripts.")
            && facts
                .calls_by_path
                .get(path)
                .is_some_and(|calls| calls.iter().any(starts_loop));
        let Some(file) = syntax.get(path) else {
            continue;
        };
        for function in &file.functions {
            if !function.is_async {
                continue;
            }
            let key = definition_key(path, function);
            let Some(id) = graph.node_id(&key) else {
                continue;
            };
            // Only split a submitted entry from its ordinary callers within
            // this framework. A separate runner elsewhere is not evidence
            // that a private helper should become an independent API.
            if facts.submitted.contains(&key) {
                graph.submitted.insert(id);
            } else if installed && !private_loop {
                graph.home_assistant_entries.insert(id);
            }
        }
    }
}

fn starts_loop(call: &SemanticCall) -> bool {
    let SemanticTarget::ExternalQualifiedNames(names) = &call.target else {
        return false;
    };
    names.iter().any(|name| {
        matches!(
            name.as_str(),
            "asyncio.run" | "asyncio.runners.run" | "asyncio.Runner" | "asyncio.new_event_loop"
        ) || name.ends_with(".run_until_complete")
    })
}

// Use local imports and direct constructors only. A bare @app.get or a
// function named "connect" is not evidence that a framework invokes it.
fn roles(syntax: &FileSyntax) -> BTreeMap<u32, Role> {
    let facts = &syntax.context;
    if facts.decorators.is_empty()
        && facts.callbacks.is_empty()
        && !syntax.classes.iter().any(|class| class.bases.len() == 1)
    {
        return BTreeMap::new();
    }
    let mut names = BTreeMap::new();
    let mut shadowed = BTreeSet::new();
    let mut functions = BTreeMap::new();
    for function in &syntax.functions {
        if function.qualified_name == function.name {
            let name = function.name.as_str();
            if functions.insert(name, function.location.start).is_some() {
                shadowed.insert(name);
            }
        }
    }
    for import in &syntax.imports {
        if facts.imports.binary_search(&import.location.start).is_err() {
            continue;
        }
        let module = import.module.as_deref().unwrap_or_default();
        let (name, full) = if let Some(item) = &import.name {
            (
                import.alias.as_deref().unwrap_or(item),
                format!("{module}.{item}"),
            )
        } else if let Some(alias) = &import.alias {
            (alias.as_str(), module.to_owned())
        } else {
            let root = module.split('.').next().unwrap_or_default();
            (root, root.to_owned())
        };
        if import.level != 0 || names.get(name).is_some_and(|v| v != &full) {
            shadowed.insert(name);
        }
        names.insert(name, full);
    }
    for name in functions
        .keys()
        .copied()
        .chain(syntax.classes.iter().map(|c| c.qualified_name.as_str()))
    {
        if names.contains_key(name) {
            shadowed.insert(name);
        }
    }
    let mut constructors = BTreeMap::new();
    for (name, constructor) in &facts.bindings {
        let name = name.as_str();
        if names.contains_key(name)
            || functions.contains_key(name)
            || constructors.insert(name, constructor.as_deref()).is_some()
        {
            shadowed.insert(name);
        }
    }
    names.retain(|name, _| !shadowed.contains(name));
    for (name, constructor) in constructors {
        if let Some(path) = constructor
            && !shadowed.contains(name)
            && let Some(owner) = expand(&names, path)
        {
            names.insert(name, owner);
        }
    }

    let mut entries = BTreeMap::new();
    for (offset, path, event) in &facts.decorators {
        if let Some(full) = expand(&names, path)
            && let Some(role) = decorator(&full, event.as_deref())
        {
            entries.entry(*offset).or_insert(role);
        }
    }
    for (path, argument, callback) in &facts.callbacks {
        if !shadowed.contains(callback.as_str())
            && let Some(offset) = functions.get(callback.as_str())
            && let Some(full) = expand(&names, path)
            && let Some(role) = registration(&full, argument)
        {
            entries.entry(*offset).or_insert(role);
        }
    }
    let bases: BTreeMap<_, _> = syntax
        .classes
        .iter()
        .filter(|c| c.bases.len() == 1)
        .filter_map(|c| Some((c.qualified_name.as_str(), expand(&names, &c.bases[0])?)))
        .collect();
    for function in &syntax.functions {
        if let Some((parent, method)) = function.qualified_name.rsplit_once('.')
            && let Some(base) = bases.get(parent)
            && let Some(role) = handler(base, method)
        {
            entries.entry(function.location.start).or_insert(role);
        }
    }
    entries
}

fn expand(names: &BTreeMap<&str, String>, path: &str) -> Option<String> {
    let root = path.split('.').next()?;
    Some(format!("{}{}", names.get(root)?, &path[root.len()..]))
}

fn http_method(name: &str) -> bool {
    matches!(
        name,
        "get" | "put" | "post" | "delete" | "patch" | "head" | "options" | "trace"
    )
}

fn decorator(path: &str, literal: Option<&str>) -> Option<Role> {
    use EntryKind::{Background, Connection, LazyInit, Message, Route, Shutdown, Startup, Worker};
    let (owner, method) = path.rsplit_once('.')?;
    let role = match owner {
        "fastapi.FastAPI"
        | "fastapi.APIRouter"
        | "fastapi.routing.APIRouter"
        | "starlette.applications.Starlette"
        | "starlette.routing.Router" => {
            let entry = match method {
                "route" | "api_route" | "middleware" => Route,
                "websocket" | "websocket_route" => Connection,
                "on_event" => match literal? {
                    "startup" => Startup,
                    "shutdown" => Shutdown,
                    _ => return None,
                },
                verb if http_method(verb) && owner.starts_with("fastapi.") => Route,
                _ => return None,
            };
            (
                entry,
                if owner.starts_with("fastapi.") {
                    "fastapi"
                } else {
                    "starlette"
                },
            )
        }
        "aiohttp.web.RouteTableDef" | "aiohttp.web_routedef.RouteTableDef"
            if http_method(method) || method == "route" =>
        {
            (Route, "aiohttp")
        }
        "aiohttp.web" if method == "middleware" => (Route, "aiohttp"),
        "django.views.decorators.http"
            if matches!(
                method,
                "require_http_methods" | "require_GET" | "require_POST" | "require_safe"
            ) =>
        {
            (Route, "django")
        }
        "django.views.decorators.csrf" if matches!(method, "csrf_exempt" | "csrf_protect") => {
            (Route, "django")
        }
        "django.contrib.auth.decorators"
            if matches!(method, "login_required" | "permission_required") =>
        {
            (Route, "django")
        }
        "discord.ext.commands.Bot"
        | "discord.Client"
        | "discord.ext.commands"
        | "discord.app_commands"
        | "discord.ext.commands.Cog"
            if matches!(
                method,
                "event" | "listen" | "listener" | "command" | "hybrid_command" | "group"
            ) =>
        {
            (Message, "discord.py")
        }
        "discord.ext.tasks" if method == "loop" => (Background, "discord.py"),
        "celery" if method == "shared_task" => (Worker, "celery"),
        "celery.Celery" | "celery.current_app" if method == "task" => (Worker, "celery"),
        "functools" if matches!(method, "cache" | "cached_property" | "lru_cache") => {
            return Some((LazyInit, None));
        }
        _ => return None,
    };
    Some((role.0, Some(role.1)))
}

fn registration(path: &str, argument: &str) -> Option<Role> {
    use EntryKind::{Background, Connection, Route, Shutdown, Startup};
    let role = match (path, argument) {
        ("fastapi.FastAPI.add_api_route" | "fastapi.APIRouter.add_api_route", "1" | "endpoint") => {
            (Route, "fastapi")
        }
        ("fastapi.FastAPI" | "fastapi.APIRouter", "lifespan") => (Startup, "fastapi"),
        ("starlette.applications.Starlette", "lifespan") => (Startup, "starlette"),
        (
            "starlette.routing.Route" | "starlette.applications.Starlette.add_route",
            "1" | "endpoint",
        ) => (Route, "starlette"),
        ("starlette.routing.WebSocketRoute", "1" | "endpoint") => (Connection, "starlette"),
        (
            "starlette.background.BackgroundTask" | "starlette.background.BackgroundTasks.add_task",
            "0" | "func",
        ) => (Background, "starlette"),
        ("fastapi.BackgroundTasks.add_task", "0" | "func") => (Background, "fastapi"),
        ("django.urls.path" | "django.urls.re_path", "1" | "view") => (Route, "django"),
        ("aiohttp.web.Application.on_startup.append", "0") => (Startup, "aiohttp"),
        (
            "aiohttp.web.Application.on_shutdown.append"
            | "aiohttp.web.Application.on_cleanup.append",
            "0",
        ) => (Shutdown, "aiohttp"),
        (path, "1" | "handler")
            if path.strip_prefix("aiohttp.web.").is_some_and(http_method)
                || path
                    .strip_prefix("aiohttp.web.Application.router.add_")
                    .is_some_and(http_method) =>
        {
            (Route, "aiohttp")
        }
        _ => return None,
    };
    Some((role.0, Some(role.1)))
}

fn handler(base: &str, method: &str) -> Option<Role> {
    use EntryKind::{Connection, Message, Route, Startup};
    let role = match base {
        "django.views.View" | "django.views.generic.View" | "django.views.generic.base.View"
            if http_method(method) || method == "dispatch" =>
        {
            (Route, "django")
        }
        "starlette.endpoints.HTTPEndpoint" if http_method(method) => (Route, "starlette"),
        "aiohttp.web.View" if http_method(method) => (Route, "aiohttp"),
        "discord.Client" | "discord.ext.commands.Bot" if method == "setup_hook" => {
            (Startup, "discord.py")
        }
        "discord.Client" | "discord.ext.commands.Bot" if method.starts_with("on_") => {
            (Message, "discord.py")
        }
        "channels.generic.websocket.AsyncWebsocketConsumer"
        | "channels.generic.websocket.AsyncJsonWebsocketConsumer" => match method {
            "connect" => (Connection, "django"),
            "receive" | "receive_json" => (Message, "django"),
            _ => return None,
        },
        _ => return None,
    };
    Some((role.0, Some(role.1)))
}

// Exact lifecycle method names are display hints only. Do not interpret
// these as evidence of framework registration or a new async root.
fn lifecycle(method: &str) -> Option<EntryKind> {
    match method.strip_prefix('_').unwrap_or(method) {
        "startup" | "on_startup" | "start_unsafe" | "initialize" => Some(EntryKind::Startup),
        "shutdown" | "on_shutdown" => Some(EntryKind::Shutdown),
        "connect" | "open_connection" | "create_connection" => Some(EntryKind::Connection),
        "lazy_init" | "lazy_initialize" | "initialize_if_needed" => Some(EntryKind::LazyInit),
        _ => None,
    }
}

pub(crate) struct ContextIndex(BTreeMap<String, (ExecutionContext, Vec<SourceLocation>)>);

impl ContextIndex {
    pub(crate) fn new<'a>(
        root: &Utf8Path,
        syntax_by_path: impl IntoIterator<Item = (&'a Utf8PathBuf, &'a FileSyntax)>,
    ) -> Self {
        let mut definitions = BTreeMap::new();
        for (path, syntax) in syntax_by_path {
            if syntax.kind == FileKind::Stub {
                continue;
            }
            let source = SourceContext::from_path(&relative_path(path, root));
            let fallback = match source {
                SourceContext::Test => EntryKind::Test,
                SourceContext::Example => EntryKind::Example,
                SourceContext::Application => EntryKind::Unknown,
            };
            let roles = roles(syntax);
            let classes = syntax
                .classes
                .iter()
                .map(|c| c.qualified_name.as_str())
                .collect::<BTreeSet<_>>();
            for function in &syntax.functions {
                let offset = function.location.start;
                let (entry, framework) = roles.get(&offset).copied().unwrap_or_else(|| {
                    let hint = function
                        .qualified_name
                        .rsplit_once('.')
                        .filter(|(parent, _)| classes.contains(parent))
                        .and_then(|(_, method)| lifecycle(method));
                    (hint.unwrap_or(fallback), None)
                });
                let context = ExecutionContext {
                    source,
                    entry,
                    framework,
                    cached: entry == EntryKind::LazyInit,
                    repeated: false,
                };
                let loops = syntax
                    .context
                    .repeated
                    .get(&offset)
                    .cloned()
                    .unwrap_or_default();
                if context != ExecutionContext::default() || !loops.is_empty() {
                    definitions.insert(definition_key(path, function), (context, loops));
                }
            }
        }
        Self(definitions)
    }
    pub(crate) fn classify(&self, chain: &[ChainLink]) -> ExecutionContext {
        let mut context = ExecutionContext::default();
        for (index, link) in chain.iter().enumerate() {
            let definition = self.0.get(&link.function_name);
            if let Some((entry, ranges)) = definition {
                if index == 0 {
                    context = *entry;
                } else if context.entry == EntryKind::Unknown
                    && matches!(
                        entry.entry,
                        EntryKind::Startup
                            | EntryKind::Shutdown
                            | EntryKind::Connection
                            | EntryKind::LazyInit
                    )
                {
                    context.entry = entry.entry;
                    context.framework = entry.framework;
                }
                context.cached |= entry.cached;
                if let Some(site) = link.call_site_location {
                    context.repeated |= ranges
                        .iter()
                        .any(|r| r.start <= site.start && site.end <= r.end);
                }
            }
            context.cached |= link.edge_kind == EdgeKind::ModuleImport;
            // Preserve an explicit role over path-level evidence.
            if context.entry == EntryKind::Unknown {
                if link.edge_kind == EdgeKind::ModuleImport {
                    context.entry = EntryKind::LazyInit;
                } else if matches!(
                    link.callee_name.as_str(),
                    "socket.create_connection"
                        | "socket.socket.connect"
                        | "socket.socket.connect_ex"
                        | "http.client.HTTPConnection.connect"
                        | "http.client.HTTPSConnection.connect"
                        | "sqlite3.connect"
                        | "sqlite3.dbapi2.connect"
                ) {
                    context.entry = EntryKind::Connection;
                }
            }
        }
        context
    }
}
