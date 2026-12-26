//! Select the interactive report only for a foreground command in a human shell.

use std::ffi::{OsStr, OsString};
use std::io::{self, IsTerminal};

use sysinfo::{Pid, Process, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

/// Even an explicit request for the UI needs a usable terminal.
pub(crate) fn terminal() -> bool {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() || !io::stderr().is_terminal() {
        return false;
    }

    #[cfg(unix)]
    let size = {
        use rustix::termios::{tcgetpgrp, tcgetwinsize};

        // Background jobs can be stopped by the kernel on the first terminal read.
        let group = rustix::process::getpgrp();
        if tcgetpgrp(io::stdin()) != Ok(group)
            || tcgetpgrp(io::stdout()) != Ok(group)
            || tcgetpgrp(io::stderr()) != Ok(group)
        {
            return false;
        }
        tcgetwinsize(io::stdout()).map(|size| (size.ws_col, size.ws_row))
    };
    #[cfg(not(unix))]
    let size = ratatui::crossterm::terminal::size();

    size.is_ok_and(|(columns, rows)| columns >= 30 && rows >= 8)
}

/// An attached PTY alone is weak evidence. Require a direct shell launch and
/// fall back to ordinary output on missing or ambiguous process information.
pub(crate) fn available() -> bool {
    terminal()
        && !is_ci::uncached()
        && human_environment(|name| std::env::var_os(name))
        && shell_job().is_some()
}

fn human_environment(get: impl Fn(&str) -> Option<OsString>) -> bool {
    let usable = get("TERM").map_or(cfg!(windows), |term| {
        !term.is_empty()
            && !term.eq_ignore_ascii_case("dumb")
            && !term.eq_ignore_ascii_case("unknown")
    });
    usable
        && ["CI", "GITHUB_ACTIONS", "NONINTERACTIVE", "NO_COLOR"]
            .iter()
            .all(|key| get(key).is_none_or(|value| value.is_empty()))
        && mise_agent_env::detect_with_env(get).is_none()
}

fn inspect(system: &mut System, pid: Pid) -> Option<&Process> {
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[pid]),
        false,
        ProcessRefreshKind::nothing()
            .without_tasks()
            .with_cmd(UpdateKind::OnlyIfNotSet),
    );
    system.process(pid)
}

fn shell_job() -> Option<Pid> {
    let mut system = System::new().ok()?;
    let mut job = Pid::from_u32(std::process::id());
    let caller = inspect(&mut system, job)?.parent()?;
    let mut shell = inspect(&mut system, caller)?;

    // The documented uvx quickstart leaves uv between Strato and the shell.
    // Do not look past an arbitrary wrapper, test runner or script.
    if uv_launcher(shell.name(), shell.cmd()) {
        job = caller;
        let parent = shell.parent()?;
        shell = inspect(&mut system, parent)?;
    }
    #[cfg(unix)]
    {
        // Interactive job control gives each command its own process group.
        let group = rustix::process::getpgrp();
        if group.as_raw_pid().cast_unsigned() != job.as_u32()
            || rustix::process::getsid(None).ok()? == group
        {
            return None;
        }
    }

    interactive_shell(shell.name(), shell.cmd()).then_some(job)
}

fn program(name: &OsStr) -> String {
    let name = name.to_string_lossy().to_ascii_lowercase();
    name.strip_suffix(".exe")
        .unwrap_or(&name)
        .trim_start_matches('-')
        .to_owned()
}

fn uv_launcher(name: &OsStr, command: &[OsString]) -> bool {
    match program(name).as_str() {
        "uvx" => command.len() > 1,
        "uv" => match command {
            [_, arg, ..] if arg == "run" => true,
            [_, tool, action, ..] => tool == "tool" && (action == "run" || action == "uvx"),
            _ => false,
        },
        _ => false,
    }
}

fn interactive_shell(name: &OsStr, command: &[OsString]) -> bool {
    let [_, args @ ..] = command else {
        return false;
    };
    // Accept known interactive startup flags. A script name, command string
    // or unrecognized flag can indicate a batch job with inherited stdio.
    match program(name).as_str() {
        "bash" | "zsh" | "sh" | "ksh" | "dash" | "fish" | "nu" | "tcsh" | "csh" => {
            args.iter().all(|arg| {
                matches!(
                    arg.to_str(),
                    Some(
                        "-i" | "-l"
                            | "-il"
                            | "-li"
                            | "--login"
                            | "--interactive"
                            | "--norc"
                            | "--noediting"
                            | "--noprofile"
                    )
                )
            })
        }
        "pwsh" | "powershell" => args.iter().all(|arg| {
            ["-NoProfile", "-NoLogo", "-NoExit", "-Login"]
                .iter()
                .any(|flag| arg.eq_ignore_ascii_case(flag))
        }),
        "cmd" => args.iter().all(|arg| arg.eq_ignore_ascii_case("/d")),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn automation_and_plain_terminal_signals_override_a_capable_terminal() {
        for (key, value) in [
            ("TERM", "dumb"),
            ("TERM", ""),
            ("CI", "1"),
            ("GITHUB_ACTIONS", "true"),
            ("NONINTERACTIVE", "yes"),
            ("NO_COLOR", "1"),
            ("AI_AGENT", "custom"),
            ("CODEX_THREAD_ID", "thread"),
            ("CLAUDECODE", "1"),
        ] {
            assert!(
                !human_environment(|name| {
                    if name == key {
                        Some(value.into())
                    } else {
                        (name == "TERM").then(|| "xterm-256color".into())
                    }
                }),
                "{key}"
            );
        }
        assert!(human_environment(
            |name| (name == "TERM").then(|| "screen".into())
        ));
    }

    #[test]
    fn distinguishes_interactive_shells_from_automation() {
        for (name, command, expected) in [
            ("bash", "bash --noprofile --norc --noediting -i", true),
            ("zsh", "-zsh", true),
            ("fish", "fish -l", true),
            ("pwsh.exe", "pwsh -NoLogo", true),
            ("cmd.exe", "cmd.exe", true),
            ("bash", "", false),
            ("sh", "sh script", false),
            ("bash", "bash -ic strato", false),
            ("zsh", "zsh -c strato", false),
            ("cmd.exe", "cmd.exe /C strato", false),
            ("powershell.exe", "powershell -File run.ps1", false),
            ("python", "python", false),
        ] {
            let args: Vec<_> = command.split_whitespace().map(OsString::from).collect();
            assert_eq!(
                interactive_shell(name.as_ref(), &args),
                expected,
                "{command}"
            );
        }
    }

    #[test]
    fn recognizes_the_quickstart_launcher() {
        let args = ["uv", "tool", "uvx", "strato", "check"].map(OsString::from);
        assert!(uv_launcher("uv".as_ref(), &args));
        assert!(!uv_launcher("other".as_ref(), &args));
        assert!(!uv_launcher("uv".as_ref(), &["uv".into(), "build".into()]));
    }
}
