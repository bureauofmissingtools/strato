//! Read snapshots without checkout, filters, hooks, index writes or network fetches.
use std::{
    collections::BTreeMap,
    fs,
    io::{self, BufRead, BufReader, Read, Write},
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
};
use tempfile::TempDir;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn command(root: &Path) -> Command {
    let mut cmd = Command::new("git");
    cmd.current_dir(root)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_ALLOW_PROTOCOL", "")
        .args(["--no-replace-objects", "-c", "core.fsmonitor=false"]);
    cmd
}

fn git(root: &Path, args: &[&str]) -> Result<String> {
    let output = command(root).args(args).output()?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr)
            .trim()
            .to_owned()
            .into());
    }
    Ok(String::from_utf8(output.stdout)?)
}

fn commit(root: &Path, name: &str) -> Result<String> {
    if name.is_empty() || name.starts_with('-') || name.contains("..") || name.contains(':') {
        return Err("expected a Git revision or BASE...HEAD".into());
    }
    let id = git(
        root,
        &[
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{name}^{{commit}}"),
        ],
    )
    .map_err(|_| {
        format!("cannot resolve {name:?} to a commit. Check the ref and fetch its history first (fetch-depth: 0 in CI).")
    })?;
    Ok(id.trim().to_owned())
}

#[derive(Clone, Copy)]
enum Source<'a> {
    Tree(&'a str),
    Index,
    Working,
}

pub(super) struct Snapshots {
    _dir: TempDir,
    pub base: PathBuf,
    pub head: PathBuf,
    pub prefix: String,
    pub from: String,
    pub to: String,
    pub replay: String,
}

impl Snapshots {
    pub fn new(revision: Option<&str>, staged: bool) -> Result<Self> {
        if revision.is_none()
            && !staged
            && std::env::var("CI").is_ok_and(|value| matches!(value.as_str(), "true" | "1"))
        {
            return Err("specify BASE...HEAD in CI to compare committed changes".into());
        }
        let cwd = Path::new(".");
        let prefix = git(cwd, &["rev-parse", "--show-prefix"])?
            .trim_end_matches('\n')
            .to_owned();
        let root =
            PathBuf::from(git(cwd, &["rev-parse", "--show-toplevel"])?.trim_end_matches('\n'));
        let range = revision.and_then(|s| s.split_once("..."));
        let (from, to) = if let Some(name) = revision {
            let (left, right) = range.unwrap_or((name, "HEAD"));
            let a = commit(&root, left)?;
            let b = commit(&root, right)?;
            let bases = git(&root, &["merge-base", "--all", &a, &b]).map_err(|_| {
                format!("no common ancestor for {left} and {right}. Fetch full history (fetch-depth: 0 in CI, git fetch --unshallow in a shallow clone).")
            })?;
            if bases.lines().count() != 1 {
                return Err("multiple merge bases. Supply a unique common ancestor as BASE".into());
            }
            (bases.trim().to_owned(), b)
        } else {
            (commit(&root, "HEAD")?, String::new())
        };
        let dir = tempfile::tempdir()?;
        let base = dir.path().join("base");
        let head = dir.path().join("head");
        snapshot(&root, &base, Source::Tree(&from))?;
        let (to, replay) = if range.is_some() {
            snapshot(&root, &head, Source::Tree(&to))?;
            let replay = format!("strato diff {from}...{to}");
            (to, replay)
        } else {
            if !git(&root, &["ls-files", "-u", "-z"])?.is_empty() {
                return Err("resolve index conflicts before comparing changes".into());
            }
            if staged {
                snapshot(&root, &head, Source::Index)?;
                ("index".into(), "strato diff --staged".into())
            } else {
                snapshot(&root, &head, Source::Working)?;
                ("working tree".into(), format!("strato diff {from}"))
            }
        };
        Ok(Self {
            base: base.join(&prefix),
            head: head.join(&prefix),
            prefix,
            from,
            to,
            replay,
            _dir: dir,
        })
    }
}

// The snapshot is a fresh directory with no symlinks. Never interpret an
// object name or a path from a Git tree as an option or an absolute path.
fn input(path: &str) -> Result<bool> {
    let p = Path::new(path);
    if !p
        .components()
        .all(|c| matches!(c, Component::Normal(n) if !n.eq_ignore_ascii_case(".git")))
        || path.contains('\\')
    {
        return Err(format!("unsafe Git path {path:?}").into());
    }
    Ok(matches!(
        p.extension().and_then(|s| s.to_str()),
        Some("py" | "pyi" | "toml")
    ) || p.ends_with(".gitignore"))
}

fn snapshot(root: &Path, dest: &Path, source: Source<'_>) -> Result<()> {
    fs::create_dir_all(dest.join(".git"))?;
    let listing = match source {
        Source::Tree(id) => git(root, &["ls-tree", "-rz", id])?,
        Source::Index => git(root, &["ls-files", "--stage", "-z"])?,
        Source::Working => git(
            root,
            &[
                "ls-files",
                "--cached",
                "--others",
                "--exclude-standard",
                "-z",
            ],
        )?,
    };
    let mut blobs = Vec::new();
    for record in listing.split_terminator('\0') {
        let (header, name) = if matches!(source, Source::Working) {
            ("", record)
        } else {
            record.split_once('\t').ok_or("invalid Git listing")?
        };
        if !input(name)? {
            continue;
        }
        let out = dest.join(name);
        fs::create_dir_all(out.parent().ok_or("missing parent")?)?;
        if matches!(source, Source::Working) {
            let file = root.join(name);
            let metadata = match file.symlink_metadata() {
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                result => result?,
            };
            if !metadata.is_file() || !file.canonicalize()?.starts_with(root) {
                return Err(format!("unsupported source or symlink: {name}").into());
            }
            fs::copy(file, out)?;
        } else {
            let parts = header.split_whitespace().collect::<Vec<_>>();
            if parts.len() != 3 || !matches!(parts[0], "100644" | "100755") {
                return Err(format!("unsupported Git mode or symlink: {name}").into());
            }
            let id = if matches!(source, Source::Index) {
                parts[1]
            } else {
                parts[2]
            };
            blobs.push((id, out));
        }
    }
    if !blobs.is_empty() {
        read_blobs(root, &blobs)?;
    }
    Ok(())
}

fn read_blobs(root: &Path, blobs: &[(&str, PathBuf)]) -> Result<()> {
    let mut child = command(root)
        .args(["cat-file", "--batch"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut request = child.stdin.take().ok_or("cannot open git input")?;
    let mut response = BufReader::new(child.stdout.take().ok_or("cannot open git output")?);
    let result = (|| -> Result<()> {
        let mut header = String::new();
        for (id, path) in blobs {
            writeln!(request, "{id}")?;
            header.clear();
            response.read_line(&mut header)?;
            let size: u64 = header
                .trim_end()
                .strip_prefix(&format!("{id} blob "))
                .ok_or("missing Git blob. Fetch the required objects first.")?
                .parse()?;
            let mut file = fs::File::create_new(path)?;
            let n = io::copy(&mut response.by_ref().take(size), &mut file)?;
            let mut end = [0];
            response.read_exact(&mut end)?;
            if n != size || end != *b"\n" {
                return Err("truncated Git blob".into());
            }
        }
        Ok(())
    })();
    drop(request);
    drop(response);
    let status = child.wait()?;
    result?;
    if !status.success() {
        return Err("git cat-file failed".into());
    }
    Ok(())
}

/// Compute zero-context hunk ranges only for files on newly exposed paths.
pub(super) struct Changes<'a> {
    snapshots: &'a Snapshots,
    ranges: BTreeMap<String, Vec<std::ops::Range<usize>>>,
}

impl<'a> Changes<'a> {
    pub fn new(snapshots: &'a Snapshots) -> Self {
        Self {
            snapshots,
            ranges: BTreeMap::new(),
        }
    }

    pub fn contains(&mut self, file: &str, line: usize) -> Result<bool> {
        if !self.ranges.contains_key(file) {
            let old = self.snapshots.base.join(file);
            let new = self.snapshots.head.join(file);
            if !new.is_file() {
                return Ok(false);
            }
            if !old.is_file() {
                return Ok(true);
            }
            let output = command(&self.snapshots.head)
                .args([
                    "diff",
                    "--no-index",
                    "--no-ext-diff",
                    "--no-textconv",
                    "--no-color",
                    "--text",
                    "-U0",
                    "--",
                ])
                .arg(old)
                .arg(new)
                .output()?;
            if !matches!(output.status.code(), Some(0 | 1)) {
                return Err(format!("cannot locate changes in {file}").into());
            }
            let mut ranges = Vec::new();
            for hunk in String::from_utf8_lossy(&output.stdout)
                .lines()
                .filter(|s| s.starts_with("@@ "))
            {
                let pos = hunk
                    .split_whitespace()
                    .nth(2)
                    .and_then(|p| p.strip_prefix('+'))
                    .ok_or("invalid diff hunk")?;
                let (start, len) = pos.split_once(',').unwrap_or((pos, "1"));
                let start = start.parse::<usize>()?;
                ranges.push(start..start + len.parse::<usize>()?);
            }
            self.ranges.insert(file.to_owned(), ranges);
        }
        Ok(self.ranges[file].iter().any(|r| r.contains(&line)))
    }
}

// Configuration in an untrusted revision must not pull source or rule
// files from outside that revision. Allow sibling stub roots in monorepos.
pub(super) fn validate_config(file: &Path) -> Result<()> {
    let config: toml::Value = toml::from_str(&fs::read_to_string(file)?)?;
    let project = file.parent().ok_or("missing project root")?;
    let repo = project
        .ancestors()
        .find(|p| p.join(".git").is_dir())
        .ok_or("missing snapshot root")?;
    for keys in [
        &["tool", "strato", "src_roots"][..],
        &["tool", "strato", "stub_paths"],
        &["tool", "strato", "blocking", "library_files"],
        &["tool", "setuptools", "packages", "find", "where"],
    ] {
        let values = keys.iter().try_fold(&config, |v, k| v.get(*k));
        for value in values
            .and_then(toml::Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(toml::Value::as_str)
        {
            let mut depth = project.strip_prefix(repo)?.components().count();
            if !Path::new(value).components().all(|part| match part {
                Component::Normal(_) => {
                    depth += 1;
                    true
                }
                Component::CurDir => true,
                Component::ParentDir if depth > 0 => {
                    depth -= 1;
                    true
                }
                _ => false,
            }) {
                return Err(format!("{} must stay inside the Git snapshot", keys.join(".")).into());
            }
        }
    }
    Ok(())
}
