//! Only the explicitly requested runtime commands launch an interpreter.
use std::{ffi::OsString, io, process::Command};

use crate::args;
use std::path::PathBuf;

pub(crate) fn record(
    output: PathBuf,
    root: PathBuf,
    threshold_ms: f64,
    command: Vec<OsString>,
) -> i32 {
    let mut args = vec![
        "record".into(),
        "--output".into(),
        output.into_os_string(),
        "--root".into(),
        root.into_os_string(),
        "--threshold-ms".into(),
        threshold_ms.to_string().into(),
        "--".into(),
    ];
    args.extend(command);
    run(&args)
}

pub(crate) fn stress(
    output: PathBuf,
    root: PathBuf,
    filesystem_delay: f64,
    max_lag_ms: Option<f64>,
    paired: bool,
    command: Vec<OsString>,
) -> i32 {
    let mut args = vec![
        "stress".into(),
        "--output".into(),
        output.into_os_string(),
        "--root".into(),
        root.into_os_string(),
        "--filesystem-delay".into(),
        filesystem_delay.to_string().into(),
    ];
    if let Some(budget) = max_lag_ms {
        args.extend(["--max-lag-ms".into(), budget.to_string().into()]);
    }
    if paired {
        args.push("--paired".into());
    }
    args.push("--".into());
    args.extend(command);
    run(&args)
}

pub(crate) fn report(
    file: PathBuf,
    check: Option<PathBuf>,
    output: args::ImpactFormat,
    fail_on_unmatched: bool,
) -> i32 {
    let mut args = vec![
        "report".into(),
        file.into_os_string(),
        "--output".into(),
        match output {
            args::ImpactFormat::Text => "text",
            args::ImpactFormat::Json => "json",
        }
        .into(),
    ];
    if let Some(path) = check {
        args.extend(["--check".into(), path.into_os_string()]);
    }
    if fail_on_unmatched {
        args.push("--fail-on-unmatched".into());
    }
    run(&args)
}

fn run(args: &[OsString]) -> i32 {
    // The standalone binary can live outside the workload's virtual environment.
    // Run our own reporter in isolation. Only the explicitly supplied child
    // command loads project code. Never pass application arguments to a shell.
    let probe = include_str!("../../../python/strato/_runtime_probe.py");
    let program = format!(
        "_PROBE = {}\n{}",
        serde_json::to_string(probe).expect("string serialization"),
        include_str!("../../../python/strato/runtime.py")
    );
    // Passing both modules with -c would exceed the Windows command-line
    // limit. Keep stdin available to the workload and isolate the script.
    let directory = match tempfile::tempdir() {
        Ok(directory) => directory,
        Err(err) => {
            eprintln!("Cannot create a temporary runtime directory: {err}");
            return 2;
        }
    };
    let script = directory.path().join("runtime.py");
    if let Err(err) = std::fs::write(&script, program) {
        eprintln!("Cannot prepare the runtime script: {err}");
        return 2;
    }
    let interpreters = if cfg!(windows) {
        ["python", "python3"]
    } else {
        ["python3", "python"]
    };
    for python in interpreters {
        match Command::new(python)
            .arg("-I")
            .arg(&script)
            .args(args)
            .status()
        {
            Ok(status) => return status.code().unwrap_or(1),
            Err(err) if err.kind() == io::ErrorKind::NotFound => (),
            Err(err) => {
                eprintln!("Cannot start {python}: {err}");
                return 2;
            }
        }
    }
    eprintln!("Runtime commands require Python on PATH (python3 or python)");
    2
}
