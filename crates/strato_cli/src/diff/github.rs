//! GitHub Actions annotations and step summary. Repository strings are untrusted.
use super::{Diff, Write, count, io};
use std::{env, fs::OpenOptions};

fn escape(value: &str) -> String {
    value
        .replace('%', "%25")
        .replace('\r', "%0D")
        .replace('\n', "%0A")
}

fn property(value: &str) -> String {
    escape(value).replace(':', "%3A").replace(',', "%2C")
}

fn inline(value: &str) -> String {
    value.replace(['\r', '\n', '`', '|'], " ")
}

pub(super) fn render(diff: &Diff<'_>, out: &mut impl Write) -> io::Result<()> {
    let advisory = env::var("STRATO_ADVISORY").is_ok_and(|s| s == "true");
    let mut summary = Vec::new();
    writeln!(
        summary,
        "## Strato · {}{}\n",
        count(diff.regressions, "regression"),
        if advisory { " (advisory mode)" } else { "" }
    )?;
    writeln!(
        summary,
        "{} unchanged paths · {} no longer observed · {} advisory groups · {} coverage losses\n",
        diff.unchanged,
        diff.no_longer_observed.len(),
        diff.groups.len() - diff.regressions,
        diff.coverage_losses.len()
    )?;
    groups(diff, out, &mut summary, advisory)?;
    if !diff.coverage_losses.is_empty() {
        let level = if diff.fail_on_coverage_loss && !advisory {
            "error"
        } else {
            "warning"
        };
        writeln!(summary, "\n### Coverage losses\n")?;
        for (index, loss) in diff.coverage_losses.iter().enumerate() {
            let detail = format!(
                "{} · {} · {}",
                loss.file.unwrap_or("project"),
                loss.kind,
                loss.detail
            );
            writeln!(out, "::{level} title=Strato coverage::{}", escape(&detail))?;
            if index < 30 {
                writeln!(summary, "- `{}`", inline(&detail))?;
            }
        }
    }
    let directory = if diff.project.is_empty() {
        "repository root"
    } else {
        diff.project
    };
    writeln!(
        summary,
        "\nReproduce from `{}` with `{}`.",
        inline(directory),
        diff.reproduce
    )?;
    if let Some(path) = env::var_os("GITHUB_STEP_SUMMARY") {
        OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)?
            .write_all(&summary)?;
    }
    writeln!(
        out,
        "Strato: {}, {} coverage changes. {}",
        count(diff.regressions, "regression"),
        diff.coverage_losses.len(),
        diff.reproduce
    )
}

fn groups(
    diff: &Diff<'_>,
    out: &mut impl Write,
    summary: &mut Vec<u8>,
    advisory: bool,
) -> io::Result<()> {
    if !diff.groups.is_empty() {
        writeln!(
            summary,
            "| Result | Call chain | Location | Sites |\n|---|---|---|---:|"
        )?;
    }
    for (index, group) in diff.groups.iter().enumerate() {
        let path = format!("{}{}", diff.project, group.location.file);
        let chain = group
            .chain
            .iter()
            .map(|link| link.function.as_str())
            .collect::<Vec<_>>()
            .join(" → ");
        let level = if group.gated && !advisory {
            "error"
        } else {
            "warning"
        };
        let result = group.attribution.label();
        let terminal = group.sample_terminal;
        let location = if group.changed_line {
            "Changed call"
        } else {
            "Async boundary"
        };
        let message = format!(
            "{result} · {}\n{chain}\n{location} at {path}:{}\nBlocking operation at {}{}:{}\n{}",
            count(group.terminals.len(), "site"),
            group.location.line,
            diff.project,
            terminal.file,
            terminal.line,
            group.help
        );
        writeln!(
            out,
            "::{level} file={},line={},col={},title={}::{}",
            property(&path),
            group.location.line,
            group.location.column,
            group.code,
            escape(&message)
        )?;
        if index < 100 {
            writeln!(
                summary,
                "| {} | `{}` | `{}:{}` | {} |",
                result,
                inline(&chain),
                inline(&path),
                group.location.line,
                group.terminals.len()
            )?;
        }
    }
    if diff.groups.len() > 100 {
        writeln!(
            summary,
            "\nShowing the first 100 groups. See the job log for all changes."
        )?;
    }
    Ok(())
}
