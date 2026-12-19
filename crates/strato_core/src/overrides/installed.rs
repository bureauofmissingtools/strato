//! Inspect installed distribution headers only. Never import the package,
//! use dependency constraints as installed versions, or trust a filename alone.
use super::{CATALOG, normalize};
use pep440_rs::Version;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, BufRead, BufReader, Read},
    path::Path,
};

#[derive(Default)]
pub(crate) struct Installed {
    pub versions: BTreeSet<Version>,
    pub invalid: bool,
    pub modules: BTreeSet<String>,
}

fn headers(path: &Path, expected: &str) -> Option<Version> {
    if !fs::metadata(path).ok()?.is_file() {
        return None;
    }
    let file = fs::File::open(path).ok()?;
    let mut name = None;
    let mut version = None;
    let mut reader = BufReader::new(file.take(128 * 1024));
    let mut line = String::new();
    loop {
        line.clear();
        let size = reader.read_line(&mut line).ok()?;
        if reader.get_ref().limit() == 0 {
            return None;
        }
        if size == 0 || line.trim_end().is_empty() {
            break;
        }
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        if key.eq_ignore_ascii_case("name") {
            if name.replace(normalize(value.trim())).is_some() {
                return None;
            }
        } else if key.eq_ignore_ascii_case("version") {
            if version.is_some() {
                return None;
            }
            version = Some(value.trim().parse().ok()?);
        }
    }
    (name.as_deref() == Some(expected)).then_some(version)?
}

pub(super) fn scan(dir: &Path, found: &mut BTreeMap<String, Installed>) -> io::Result<()> {
    scan_matching(dir, found, |name| {
        CATALOG.get(name).is_some_and(|lib| !lib.release.is_empty())
    })
}

pub(crate) fn scan_matching(
    dir: &Path,
    found: &mut BTreeMap<String, Installed>,
    select: impl Fn(&str) -> bool,
) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let filename = entry.file_name();
        let Some(filename) = filename.to_str() else {
            continue;
        };
        let (stem, metadata) = if let Some(stem) = filename.strip_suffix(".dist-info") {
            (stem, "METADATA")
        } else if let Some(stem) = filename.strip_suffix(".egg-info") {
            (stem, "PKG-INFO")
        } else {
            continue;
        };
        // Modern dist-info escapes distribution dashes as underscores.
        let (raw, suffix) = stem
            .split_once('-')
            .map_or((stem, None), |(n, v)| (n, Some(v)));
        let name = normalize(raw);
        if !select(&name) {
            continue;
        }
        let mut path = entry.path();
        if path.is_dir() {
            path.push(metadata);
        }
        let record = found.entry(name.clone()).or_default();
        match headers(&path, &name) {
            Some(v)
                if metadata == "PKG-INFO"
                    || suffix.is_some_and(|s| {
                        s.parse::<Version>()
                            .is_ok_and(|file_version| file_version == v)
                    }) =>
            {
                record.versions.insert(v);
                if metadata == "METADATA" && !CATALOG.contains_key(name.as_str()) {
                    let owned = path.with_file_name("RECORD");
                    if owned.is_file()
                        && let Ok(file) = fs::File::open(owned)
                    {
                        for line in BufReader::new(file.take(1024 * 1024))
                            .lines()
                            .map_while(Result::ok)
                        {
                            if let Some((module, _)) = line.split_once('/') {
                                record.modules.insert(module.to_owned());
                            }
                        }
                    }
                }
            }
            _ => record.invalid = true,
        }
    }
    Ok(())
}
