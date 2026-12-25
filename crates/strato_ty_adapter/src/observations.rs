//! Revalidate the filesystem questions ty asked, including failed probes.
//! Project sources are validated separately against discovery's exact bytes.
use std::{collections::HashMap, io, sync::Mutex};

use ruff_db::system::{
    DirectoryEntry, FileType, Metadata, OsSystem, System, SystemPath, SystemPathBuf,
};

#[derive(Debug, Default)]
pub(crate) struct Observations(Mutex<State>);

type Listing = Vec<Answer<(SystemPathBuf, FileType)>>;
type Answer<T> = Result<T, io::ErrorKind>;

#[derive(Debug, Default)]
struct State {
    metadata: HashMap<SystemPathBuf, Answer<Metadata>>,
    reads: HashMap<SystemPathBuf, Answer<String>>,
    canonical: HashMap<SystemPathBuf, Answer<SystemPathBuf>>,
    same: HashMap<(SystemPathBuf, SystemPathBuf), Answer<bool>>,
    listings: HashMap<SystemPathBuf, Answer<Listing>>,
    binaries: HashMap<String, Option<SystemPathBuf>>,
    unsupported: bool,
}

fn answer<T>(result: io::Result<T>) -> Answer<T> {
    result.map_err(|err| err.kind())
}

fn listing(os: &OsSystem, path: &SystemPath) -> io::Result<Vec<io::Result<DirectoryEntry>>> {
    Ok(os.read_directory(path)?.collect())
}

fn entries(items: &[io::Result<DirectoryEntry>]) -> Listing {
    items
        .iter()
        .map(|item| {
            item.as_ref()
                .map(|e| (e.path().to_path_buf(), e.file_type()))
                .map_err(io::Error::kind)
        })
        .collect()
}

impl Observations {
    pub(crate) fn valid(&self, os: &OsSystem) -> bool {
        let state = self.0.lock().unwrap();
        !state.unsupported
            && state
                .metadata
                .iter()
                .all(|(p, m)| answer(os.path_metadata(p)) == *m)
            && state
                .canonical
                .iter()
                .all(|(p, c)| answer(os.canonicalize_path(p)) == *c)
            && state
                .same
                .iter()
                .all(|((a, b), v)| answer(os.is_same_file(a, b)) == *v)
            && state.binaries.iter().all(|(n, b)| os.which(n).ok() == *b)
            && state
                .listings
                .iter()
                .all(|(p, d)| answer(listing(os, p).map(|v| entries(&v))) == *d)
            && state
                .reads
                .iter()
                .all(|(p, s)| answer(os.read_to_string(p)) == *s)
    }

    pub(crate) fn unsupported(&self) {
        self.0.lock().unwrap().unsupported = true;
    }

    pub(crate) fn metadata(&self, path: &SystemPath, value: &io::Result<Metadata>) {
        let mut state = self.0.lock().unwrap();
        state
            .metadata
            .entry(path.to_path_buf())
            .or_insert_with(|| value.as_ref().cloned().map_err(io::Error::kind));
    }

    pub(crate) fn read(&self, path: &SystemPath, value: &io::Result<String>) {
        self.0
            .lock()
            .unwrap()
            .reads
            .entry(path.to_path_buf())
            .or_insert_with(|| value.as_ref().cloned().map_err(io::Error::kind));
    }

    pub(crate) fn canonical(&self, path: &SystemPath, value: &io::Result<SystemPathBuf>) {
        self.0
            .lock()
            .unwrap()
            .canonical
            .entry(path.to_path_buf())
            .or_insert_with(|| value.as_ref().cloned().map_err(io::Error::kind));
    }

    pub(crate) fn same(&self, a: &SystemPath, b: &SystemPath, value: &io::Result<bool>) {
        self.0
            .lock()
            .unwrap()
            .same
            .entry((a.to_path_buf(), b.to_path_buf()))
            .or_insert_with(|| value.as_ref().copied().map_err(io::Error::kind));
    }

    pub(crate) fn binary(&self, name: &str, value: Option<&SystemPathBuf>) {
        self.0
            .lock()
            .unwrap()
            .binaries
            .entry(name.to_string())
            .or_insert_with(|| value.cloned());
    }

    pub(crate) fn directory(
        &self,
        os: &OsSystem,
        path: &SystemPath,
    ) -> io::Result<Vec<io::Result<DirectoryEntry>>> {
        let result = listing(os, path);
        self.0
            .lock()
            .unwrap()
            .listings
            .entry(path.to_path_buf())
            .or_insert_with(|| result.as_ref().map(|v| entries(v)).map_err(io::Error::kind));
        result
    }
}
