//! Short-lived local worker for expensive, read-only checks. The worker can
//! only repeat its original command. Clients send no paths or configuration.
use std::{
    env, fs,
    io::{self, Read, Write},
    os::{
        linux::net::SocketAddrExt,
        unix::{
            fs::MetadataExt,
            net::{SocketAddr, UnixListener, UnixStream},
            process::CommandExt,
        },
    },
    path::PathBuf,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    net::sockopt::socket_peercred,
    process::{getegid, geteuid},
};
use sha2::{Digest, Sha256};
use strato_core::{
    AnalysisOptions, AnalysisSession, discovery::discover_paths, impact::check_discovered,
};

const WORKER: &str = "strato-session";
// Even compact projects can resolve substantial installed dependencies.
// Keep tiny commands in-process to avoid worker startup and retained memory.
const MIN_SOURCE_BYTES: usize = 32 * 1024;
const MAX_RESPONSE: usize = 64 * 1024 * 1024;

fn address() -> io::Result<SocketAddr> {
    let mut hash = Sha256::new();
    hash.update(geteuid().as_raw().to_le_bytes());
    hash.update(getegid().as_raw().to_le_bytes());
    for path in [
        ".",
        "/proc/self/exe",
        "/proc/self/ns/mnt",
        "/proc/self/ns/user",
        "/proc/self/root",
    ] {
        let meta = fs::metadata(path)?;
        hash.update(meta.dev().to_le_bytes());
        hash.update(meta.ino().to_le_bytes());
    }
    let mut field = |s: &std::ffi::OsStr| {
        hash.update(s.len().to_le_bytes());
        hash.update(s.as_encoded_bytes());
    };
    field(env::current_dir()?.as_os_str());
    for arg in env::args_os().skip(1) {
        field(&arg);
    }
    hash.update([0xff]);
    // Never expose environment values or paths in socket names.
    for (k, v) in env::vars_os().collect::<std::collections::BTreeMap<_, _>>() {
        for s in [k, v] {
            hash.update(s.len().to_le_bytes());
            hash.update(s.as_encoded_bytes());
        }
    }
    SocketAddr::from_abstract_name(hash.finalize())
}

fn receive(mut input: impl Read) -> Option<i32> {
    // Buffer one complete response so a dying worker can be retried locally
    // without printing partial results. No diagnostics are persisted.
    let mut header = [0u8; 5];
    input.read_exact(&mut header).ok()?;
    let size = u32::from_le_bytes(header[1..].try_into().ok()?) as usize;
    if header[0] > 1 || size > MAX_RESPONSE {
        return None;
    }
    let mut bytes = vec![0; size];
    input.read_exact(&mut bytes).ok()?;
    Some(super::write_output(header[0].into(), |out| {
        out.write_all(&bytes)
    }))
}

fn trusted(socket: &UnixStream) -> bool {
    socket_peercred(socket).is_ok_and(|peer| peer.uid == geteuid() && peer.gid == getegid())
}

pub(super) fn check(
    paths: &[PathBuf],
    options: &AnalysisOptions,
    quiet: bool,
    details: bool,
) -> Option<i32> {
    let address = address().ok()?;
    if env::args_os().next().is_some_and(|s| s == WORKER) {
        let result = serve(&address, paths, options, quiet, details);
        return Some(if result.is_ok() { 0 } else { 2 });
    }
    if let Ok(stream) = UnixStream::connect_addr(&address) {
        if !trusted(&stream) {
            return None;
        }
        stream
            .set_read_timeout(Some(Duration::from_secs(30)))
            .ok()?;
        return receive(stream);
    }
    // Avoid resident databases and process creation for small projects.
    let manifest = discover_paths(paths, options).ok()?;
    if !manifest.config.session_enabled
        || manifest.files.iter().map(|f| f.source.len()).sum::<usize>() < MIN_SOURCE_BYTES
    {
        let result = check_discovered(None, manifest, paths, options, |diagnostics| {
            if details {
                std::collections::BTreeSet::new()
            } else {
                super::output::text::candidates(diagnostics)
            }
        });
        return Some(match result {
            Ok((analysis, projections)) => super::write_output(analysis.exit_code, |out| {
                super::render(out, &analysis, quiet, details, &projections)
            }),
            Err(error) => super::handle_error(error),
        });
    }
    drop(manifest);
    let mut child = Command::new("/proc/self/exe")
        .arg0(WORKER)
        .args(env::args_os().skip(1))
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let response = receive(child.stdout.take()?);
    if response.is_none() {
        let _ = child.wait();
    }
    response
}

fn serve(
    address: &SocketAddr,
    paths: &[PathBuf],
    options: &AnalysisOptions,
    quiet: bool,
    details: bool,
) -> io::Result<()> {
    let listener = UnixListener::bind_addr(address)?;
    // Locks are automatically released on exit, including a killed worker.
    let _slot = (0..3)
        .find_map(|slot| {
            let name = format!("strato-worker-{}-{slot}", geteuid().as_raw());
            UnixListener::bind_addr(&SocketAddr::from_abstract_name(name).ok()?).ok()
        })
        .ok_or_else(|| io::Error::other("worker limit reached"))?;
    let mut session = AnalysisSession::default();
    let mut respond = |out: &mut dyn Write| -> io::Result<()> {
        let manifest = discover_paths(paths, options).map_err(io::Error::other)?;
        if !manifest.config.session_enabled {
            return Err(io::Error::other("session disabled"));
        }
        let (analysis, projections) = check_discovered(
            Some(&mut session),
            manifest,
            paths,
            options,
            |diagnostics| {
                if details {
                    std::collections::BTreeSet::new()
                } else {
                    super::output::text::candidates(diagnostics)
                }
            },
        )
        .map_err(io::Error::other)?;
        let mut bytes = Vec::new();
        super::render(&mut bytes, &analysis, quiet, details, &projections)?;
        if bytes.len() > MAX_RESPONSE {
            return Err(io::Error::other("large response"));
        }
        out.write_all(&[u8::try_from(analysis.exit_code).map_err(io::Error::other)?])?;
        out.write_all(
            &u32::try_from(bytes.len())
                .map_err(io::Error::other)?
                .to_le_bytes(),
        )?;
        out.write_all(&bytes)?;
        out.flush()
    };
    respond(&mut io::stdout().lock())?;
    // Release the slot promptly if a temporary workspace is removed.
    let timeout = Timespec {
        tv_sec: 0,
        tv_nsec: 200_000_000,
    };
    let mut last = Instant::now();
    let mut remaining = 31;
    while remaining > 0 && last.elapsed() < Duration::from_secs(15) {
        let mut fds = [PollFd::new(&listener, PollFlags::IN)];
        if poll(&mut fds, Some(&timeout))? == 0 {
            if env::current_dir().is_err() {
                break;
            }
            continue;
        }
        let (mut client, _) = listener.accept()?;
        if !trusted(&client) {
            continue;
        }
        remaining -= 1;
        client.set_write_timeout(Some(Duration::from_secs(5)))?;
        respond(&mut client)?;
        last = Instant::now();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::receive;

    #[test]
    fn incomplete_or_invalid_replies_fall_back_before_output() {
        for bytes in [
            &[][..],
            &[1, 4, 0, 0, 0, 1],
            &[3, 0, 0, 0, 0],
            &[0, 0, 0, 0, 5],
        ] {
            assert_eq!(receive(bytes), None);
        }
    }
}
