//! Built-in blocking database seed entries.

use crate::types::{BlockingCategory, BlockingConfig, BlockingDatabase, BlockingEntry};

/// Build the effective blocking database from built-ins plus config overrides.
#[must_use]
pub fn effective_database(config: &BlockingConfig) -> BlockingDatabase {
    let mut database = builtins();
    crate::overrides::apply_base(&mut database);
    apply_config(&mut database, config);
    database
}

pub(crate) fn apply_config(database: &mut BlockingDatabase, config: &BlockingConfig) {
    for removed in &config.remove {
        database.entries.remove(removed);
    }
    for (name, rule) in &config.rules {
        database.configured_entries.insert(name.clone());
        rule.install(database);
    }
    for entry in &config.add {
        database.configured_entries.insert(entry.name.clone());
        database.entries.insert(entry.name.clone(), entry.clone());
    }
    database
        .blocking_modules
        .extend(config.blocking_modules.iter().cloned());
}

fn builtins() -> BlockingDatabase {
    let mut database = BlockingDatabase::default();
    for &(owner, members, help, category) in BUILTIN_FAMILIES {
        for member in members.split_ascii_whitespace() {
            let name = format!("{owner}.{member}");
            let entry = BlockingEntry {
                name: name.clone(),
                help: help.into(),
                category,
            };
            database.entries.insert(name, entry);
        }
    }
    database
}

// Group by public owner, remediation and category. Each member still has an
// independent canonical name for lookup, user overrides and diagnostics.
const BUILTIN_FAMILIES: &[(&str, &str, &str, BlockingCategory)] = &[
    (
        "sqlite3",
        "connect",
        "Use aiosqlite",
        BlockingCategory::DatabaseIo,
    ),
    (
        "sqlite3.Connection",
        "commit execute executemany executescript rollback",
        "Use aiosqlite",
        BlockingCategory::DatabaseIo,
    ),
    (
        "sqlite3.Cursor",
        "execute executemany executescript fetchall fetchmany fetchone",
        "Use aiosqlite",
        BlockingCategory::DatabaseIo,
    ),
    (
        "builtins",
        "open",
        "Use aiofiles.open()",
        BlockingCategory::FileIo,
    ),
    (
        "codecs",
        "open",
        "Offload opening and using the encoded file to a worker thread",
        BlockingCategory::FileIo,
    ),
    (
        "glob",
        "glob iglob",
        "Use run_in_executor",
        BlockingCategory::FileIo,
    ),
    (
        "grp",
        "getgrgid getgrnam",
        "Offload the group lookup",
        BlockingCategory::Other,
    ),
    (
        "importlib",
        "reload",
        "Reload modules outside the event loop",
        BlockingCategory::FileIo,
    ),
    (
        "importlib.machinery.SourceFileLoader",
        "exec_module",
        "Load the module before starting the event loop or offload the import",
        BlockingCategory::FileIo,
    ),
    (
        "io",
        "FileIO",
        "Offload the file operation",
        BlockingCategory::FileIo,
    ),
    (
        "io",
        "open",
        "Use aiofiles.open()",
        BlockingCategory::FileIo,
    ),
    (
        "io.BufferedRandom",
        "flush read readinto readline readlines seek write writelines",
        "Offload the file operation",
        BlockingCategory::FileIo,
    ),
    (
        "io.BufferedReader",
        "close peek read readinto readline readlines seek",
        "Offload the file operation",
        BlockingCategory::FileIo,
    ),
    (
        "io.BufferedWriter",
        "flush seek write writelines",
        "Offload the file operation",
        BlockingCategory::FileIo,
    ),
    (
        "io.FileIO",
        "flush read readinto readline readlines seek write writelines",
        "Offload the file operation",
        BlockingCategory::FileIo,
    ),
    (
        "io.TextIOWrapper",
        "flush read readline readlines seek write writelines",
        "Offload the file operation",
        BlockingCategory::FileIo,
    ),
    (
        "json",
        "load dump",
        "Offload the file operation",
        BlockingCategory::FileIo,
    ),
    (
        "yaml",
        "load safe_load dump safe_dump",
        "Offload the file operation",
        BlockingCategory::FileIo,
    ),
    ("os", "fdopen", "Use aiofiles", BlockingCategory::FileIo),
    (
        "os",
        "read write",
        "Use aiofiles or run_in_executor",
        BlockingCategory::FileIo,
    ),
    (
        "os",
        "access chdir chmod chown fdatasync fstat fstatvfs fsync ftruncate fwalk link listdir lstat makedirs mkdir open pread pwrite readlink readv remove removedirs rename renames replace rmdir scandir stat statvfs symlink truncate unlink utime walk writev",
        "Use run_in_executor",
        BlockingCategory::FileIo,
    ),
    (
        "os.DirEntry",
        "stat",
        "Use run_in_executor",
        BlockingCategory::FileIo,
    ),
    (
        "os.path",
        "exists getatime getctime getmtime getsize isdir isfile islink ismount lexists realpath samefile",
        "Use run_in_executor",
        BlockingCategory::FileIo,
    ),
    (
        "pathlib.Path",
        "read_bytes read_text write_bytes write_text",
        "Use aiofiles",
        BlockingCategory::FileIo,
    ),
    (
        "pathlib.Path",
        "open",
        "Use aiofiles.open()",
        BlockingCategory::FileIo,
    ),
    (
        "pathlib.Path",
        "chmod exists glob hardlink_to is_dir is_file is_mount is_symlink iterdir lchmod lstat mkdir readlink rename replace resolve rglob rmdir samefile stat symlink_to touch unlink walk",
        "Use run_in_executor",
        BlockingCategory::FileIo,
    ),
    (
        "mailbox.Maildir",
        "add",
        "Offload the mailbox write",
        BlockingCategory::FileIo,
    ),
    (
        "pwd",
        "getpwnam getpwuid",
        "Offload the user account lookup",
        BlockingCategory::Other,
    ),
    (
        "shutil",
        "chown copy copy2 copyfile copyfileobj copymode copystat copytree disk_usage make_archive move rmtree unpack_archive which",
        "Use run_in_executor",
        BlockingCategory::FileIo,
    ),
    (
        "ssl",
        "create_default_context",
        "Create the TLS context before starting the event loop or offload certificate loading",
        BlockingCategory::FileIo,
    ),
    (
        "ssl.SSLContext",
        "load_verify_locations",
        "Load CA files before starting the event loop or offload the file access",
        BlockingCategory::FileIo,
    ),
    (
        "ssl.SSLContext",
        "load_cert_chain",
        "Load certificates before starting the event loop or offload the file access",
        BlockingCategory::FileIo,
    ),
    (
        "zipfile",
        "ZipFile",
        "Offload opening the archive",
        BlockingCategory::FileIo,
    ),
    (
        "zipfile.ZipFile",
        "extract extractall",
        "Offload archive extraction",
        BlockingCategory::FileIo,
    ),
    (
        "tempfile._TemporaryFileWrapper",
        "close flush write",
        "Offload the file operation",
        BlockingCategory::FileIo,
    ),
    (
        "tempfile",
        "NamedTemporaryFile TemporaryDirectory TemporaryFile mkdtemp mkstemp",
        "Offload file creation and access",
        BlockingCategory::FileIo,
    ),
    (
        "http.client.HTTPConnection",
        "connect getresponse request",
        "Use aiohttp",
        BlockingCategory::NetworkIo,
    ),
    (
        "http.client.HTTPResponse",
        "read readinto readline readlines",
        "Use aiohttp",
        BlockingCategory::NetworkIo,
    ),
    (
        "http.client.HTTPSConnection",
        "connect getresponse request",
        "Use aiohttp",
        BlockingCategory::NetworkIo,
    ),
    (
        "smtplib",
        "LMTP SMTP SMTP_SSL",
        "Offload the SMTP session with asyncio.to_thread()",
        BlockingCategory::NetworkIo,
    ),
    (
        "smtplib.LMTP",
        "connect",
        "Offload the SMTP session with asyncio.to_thread()",
        BlockingCategory::NetworkIo,
    ),
    (
        "smtplib.SMTP",
        "connect login quit send_message sendmail starttls",
        "Offload the SMTP session with asyncio.to_thread()",
        BlockingCategory::NetworkIo,
    ),
    (
        "socket",
        "create_connection",
        "Use asyncio.open_connection()",
        BlockingCategory::NetworkIo,
    ),
    (
        "socket",
        "getaddrinfo getfqdn gethostbyaddr gethostbyname gethostbyname_ex getnameinfo",
        "Use loop.getaddrinfo(), loop.getnameinfo() or offload DNS lookup",
        BlockingCategory::NetworkIo,
    ),
    (
        "socket.socket",
        "recvfrom",
        "Use asyncio datagram",
        BlockingCategory::NetworkIo,
    ),
    (
        "socket.socket",
        "connect connect_ex recv recv_into recvfrom_into recvmsg recvmsg_into send sendall sendfile sendmsg sendto",
        "Use asyncio streams",
        BlockingCategory::NetworkIo,
    ),
    (
        "socket.socket",
        "accept",
        "Use asyncio.start_server()",
        BlockingCategory::NetworkIo,
    ),
    (
        "urllib.request.OpenerDirector",
        "open",
        "Use aiohttp or httpx.AsyncClient",
        BlockingCategory::NetworkIo,
    ),
    (
        "urllib.request",
        "urlopen urlretrieve",
        "Use aiohttp",
        BlockingCategory::NetworkIo,
    ),
    (
        "concurrent.futures",
        "as_completed wait",
        "Await wrapped futures with asyncio.wait",
        BlockingCategory::Other,
    ),
    (
        "concurrent.futures.Future",
        "exception result",
        "Use await asyncio.wrap_future(future)",
        BlockingCategory::Other,
    ),
    (
        "queue.LifoQueue",
        "get join put",
        "Use asyncio.Queue for async coordination",
        BlockingCategory::Other,
    ),
    (
        "queue.PriorityQueue",
        "get join put",
        "Use asyncio.Queue for async coordination",
        BlockingCategory::Other,
    ),
    (
        "queue.Queue",
        "get join put",
        "Use asyncio.Queue for async coordination",
        BlockingCategory::Other,
    ),
    (
        "queue.SimpleQueue",
        "get",
        "Use asyncio.Queue for async coordination",
        BlockingCategory::Other,
    ),
    (
        "select",
        "select",
        "Use asyncio event loop I/O callbacks",
        BlockingCategory::Other,
    ),
    (
        "selectors.BaseSelector",
        "select",
        "Use asyncio event loop I/O callbacks",
        BlockingCategory::Other,
    ),
    (
        "threading.Barrier",
        "wait",
        "Use asyncio.Barrier where available",
        BlockingCategory::Other,
    ),
    (
        "threading.BoundedSemaphore",
        "acquire",
        "Use asyncio.Lock or asyncio.Semaphore",
        BlockingCategory::Other,
    ),
    (
        "threading.Condition",
        "acquire wait wait_for",
        "Use asyncio.Condition",
        BlockingCategory::Other,
    ),
    (
        "threading.Event",
        "wait",
        "Use asyncio.Event for async coordination",
        BlockingCategory::Other,
    ),
    (
        "threading.Lock",
        "acquire",
        "Use asyncio.Lock or asyncio.Semaphore",
        BlockingCategory::Other,
    ),
    (
        "threading.RLock",
        "acquire",
        "Use asyncio.Lock or asyncio.Semaphore",
        BlockingCategory::Other,
    ),
    (
        "threading.Semaphore",
        "acquire",
        "Use asyncio.Lock or asyncio.Semaphore",
        BlockingCategory::Other,
    ),
    (
        "threading.Thread",
        "join",
        "Offload the thread join or use asyncio tasks",
        BlockingCategory::Other,
    ),
    (
        "time",
        "sleep",
        "Use asyncio.sleep()",
        BlockingCategory::Sleep,
    ),
    (
        "os",
        "popen system",
        "Use asyncio.create_subprocess_shell()",
        BlockingCategory::Subprocess,
    ),
    (
        "os",
        "wait wait3 wait4 waitid waitpid",
        "Wait for the child process asynchronously",
        BlockingCategory::Subprocess,
    ),
    (
        "subprocess",
        "Popen call check_call check_output getoutput getstatusoutput run",
        "Use asyncio.create_subprocess_exec()",
        BlockingCategory::Subprocess,
    ),
    (
        "subprocess.Popen",
        "communicate",
        "Use an asyncio subprocess and await process.communicate()",
        BlockingCategory::Subprocess,
    ),
    (
        "subprocess.Popen",
        "wait",
        "Use an asyncio subprocess and await process.wait()",
        BlockingCategory::Subprocess,
    ),
    (
        "builtins",
        "input",
        "Use async input library or run_in_executor",
        BlockingCategory::UserInput,
    ),
];

/// `SSLContext` can consume CA data directly, with neither file nor directory I/O.
pub(crate) fn uses_only_in_memory_ca_data(
    names: &std::collections::BTreeSet<String>,
    arguments: &[(crate::types::CallableParam, crate::types::SemanticTarget)],
) -> bool {
    use crate::types::CallableParam::{Keyword, Position};
    let supplied = |position, name: &str| {
        arguments.iter().any(|(param, _)| match param {
            Position(index) => *index == position,
            Keyword(key) => key == name,
        })
    };
    names.contains("ssl.SSLContext.load_verify_locations")
        && supplied(2, "cadata")
        && !supplied(0, "cafile")
        && !supplied(1, "capath")
}

// SMTP connects when host is truthy. Even without a connection it resolves
// the local FQDN unless the caller provides a non-None local_hostname.
fn smtp_setup_is_local(
    call: &crate::types::SemanticCall,
    conditions: &mut crate::rules::Conditions,
) -> bool {
    use crate::types::CallableParam::{Keyword, Position};
    use strato_ty_adapter::predicates::{contradicts, entails};
    let spread = call.bindings.iter().any(|(key, _)| key == " spread");
    let mut possible = Vec::new();
    for (index, name, suffix, default_blocks) in [
        (0, "host", "", false),
        (2, "local_hostname", " is None", true),
    ] {
        let key = if call.arguments.iter().any(|(p, _)| p == &Position(index)) {
            format!("#{index}")
        } else if call
            .arguments
            .iter()
            .any(|(p, _)| matches!(p, Keyword(k) if k == name))
        {
            name.to_owned()
        } else if spread {
            possible.push((" opaque".to_owned(), true));
            continue;
        } else if default_blocks {
            return false;
        } else {
            continue;
        };
        let test = [(format!("{key}{suffix}"), true)];
        if entails(&call.bindings, &test) {
            return false;
        }
        if !contradicts(&call.bindings, &test) {
            let guard = call
                .forwarded
                .iter()
                .find(|(param, _)| *param == key)
                .map_or_else(
                    || " opaque".to_owned(),
                    |(_, source)| format!("{source}{suffix}"),
                );
            possible.push((guard, true));
        }
    }
    if possible.is_empty() {
        return true;
    }
    conditions.push(strato_ty_adapter::predicates::any(&possible));
    false
}

/// Select the stream argument by its positional or keyword spelling.
pub(crate) fn parser_stream(
    names: &std::collections::BTreeSet<String>,
) -> Option<(&'static str, &'static str)> {
    names.iter().find_map(|name| match name.as_str() {
        "json.load" => Some(("#0", "fp")),
        "json.dump" => Some(("#1", "fp")),
        "yaml.load" | "yaml.safe_load" => Some(("#0", "stream")),
        "yaml.dump" | "yaml.safe_dump" => Some(("#1", "stream")),
        _ => None,
    })
}

// File consumers also accept strings and memory buffers. Require a direct
// file factory or a positive proof forwarded on this particular call chain.
fn requires_stream(
    conditions: &mut crate::rules::Conditions,
    call: &crate::types::SemanticCall,
    selectors: &[&str],
    kind: &str,
) -> bool {
    use strato_ty_adapter::predicates::evidence;
    for &param in selectors {
        if call.bindings.contains(&evidence(param, kind)) {
            return true;
        }
        if let Some((_, source)) = call.forwarded.iter().find(|(p, _)| p == param) {
            conditions.push(evidence(source.trim_end_matches('!'), kind));
            return true;
        }
    }
    false
}

/// Narrow built-in operations using argument selectors extracted from the AST.
/// Override rules and stub contracts take precedence over this built-in policy.
pub(crate) fn is_nonblocking(
    conditions: &mut crate::rules::Conditions,
    names: &std::collections::BTreeSet<String>,
    call: &crate::types::SemanticCall,
) -> bool {
    use strato_ty_adapter::predicates::{BUFFERED_INPUT, RAW_FILE};
    if call.nonblocking_socket || uses_only_in_memory_ca_data(names, &call.arguments) {
        return true;
    }
    // Both constructors also accept inputs that do not imply disk I/O.
    if names.contains("ssl.create_default_context") || names.contains("zipfile.ZipFile") {
        return !call
            .bindings
            .iter()
            .any(|(key, yes)| key == strato_ty_adapter::predicates::DISK_PATH && *yes);
    }
    if let Some((pos, kw)) = parser_stream(names) {
        return !requires_stream(conditions, call, &[pos, kw], "file");
    }
    if names.iter().any(|n| {
        matches!(
            n.as_str(),
            "smtplib.SMTP" | "smtplib.SMTP_SSL" | "smtplib.LMTP"
        )
    }) {
        return smtp_setup_is_local(call, conditions);
    }
    let mut offset = 0;
    let mut ready = false;
    for (key, value) in &call.bindings {
        match key.as_str() {
            strato_ty_adapter::predicates::FUTURE_READY => ready = *value,
            strato_ty_adapter::predicates::SQLITE_LOCAL
            | strato_ty_adapter::predicates::STREAM_PASSED
                if *value =>
            {
                return true;
            }
            RAW_FILE if !requires_stream(conditions, call, &[RAW_FILE], "raw file") => {
                return true;
            }
            BUFFERED_INPUT
                if !requires_stream(conditions, call, &[BUFFERED_INPUT], "buffered reader") =>
            {
                return true;
            }
            " unbound" => offset = 1,
            _ => {}
        }
    }
    nonblocking_poll(conditions, names, call, offset, ready)
}

fn nonblocking_poll(
    conditions: &mut crate::rules::Conditions,
    names: &std::collections::BTreeSet<String>,
    call: &crate::types::SemanticCall,
    offset: u64,
    ready: bool,
) -> bool {
    use crate::types::CallableParam::{Keyword, Position};
    let mut zero = |position: u64, name: &str| {
        let position = position + offset;
        let matches = |param: &crate::types::CallableParam| match param {
            Position(index) => *index == position,
            Keyword(key) => key == name,
        };
        if call.poll_arguments.iter().any(matches) {
            return true;
        }
        if let Some((selector, _)) = call.arguments.iter().find(|(sel, _)| matches(sel)) {
            let param = match selector {
                Position(pos) => format!("#{pos}"),
                Keyword(key) => key.clone(),
            };
            return !crate::rules::require_difference(call, &param, "0", conditions);
        }
        if call.bindings.iter().any(|(k, _)| k == " spread") {
            conditions.push((" opaque".into(), true));
        }
        false
    };
    names.iter().any(|name| match name.as_str() {
        "io.BufferedReader.read"
        | "_io.BufferedReader.read"
        | "io.FileIO.read"
        | "_io.FileIO.read" => zero(0, "size"),
        "queue.Queue.get"
        | "queue.SimpleQueue.get"
        | "_queue.SimpleQueue.get"
        | "queue.LifoQueue.get"
        | "queue.PriorityQueue.get" => zero(0, "block") || zero(1, "timeout"),
        "queue.Queue.put" | "queue.LifoQueue.put" | "queue.PriorityQueue.put" => {
            zero(1, "block") || zero(2, "timeout")
        }
        "threading.Lock.acquire"
        | "_thread.LockType.acquire"
        | "_thread.lock.acquire"
        | "threading.RLock.acquire"
        | "threading._RLock.acquire"
        | "_thread.RLock.acquire"
        | "threading.Semaphore.acquire"
        | "threading.BoundedSemaphore.acquire"
        | "threading.Condition.acquire" => zero(0, "blocking") || zero(1, "timeout"),
        "threading.Thread.join"
        | "threading.Event.wait"
        | "threading.Condition.wait"
        | "threading.Barrier.wait"
        | "selectors.BaseSelector.select"
        | "subprocess.Popen.wait" => zero(0, "timeout"),
        "concurrent.futures.Future.result"
        | "concurrent.futures.Future.exception"
        | "concurrent.futures._base.Future.result"
        | "concurrent.futures._base.Future.exception" => ready || zero(0, "timeout"),
        "concurrent.futures.as_completed" | "concurrent.futures._base.as_completed" => {
            ready || zero(1, "timeout")
        }
        "concurrent.futures.wait"
        | "concurrent.futures._base.wait"
        | "threading.Condition.wait_for" => zero(1, "timeout"),
        "select.select" => zero(3, "timeout"),
        _ => false,
    })
}
