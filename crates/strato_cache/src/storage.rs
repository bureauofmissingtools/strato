//! Cache storage read/write primitives.

use std::{
    fs,
    io::{self, Read, Write},
    path::Path,
};

use camino::{Utf8Path, Utf8PathBuf};
use serde::{Serialize, de::DeserializeOwned};
use thiserror::Error;

use crate::manifest::{CacheArtifact, CacheManifest, StorageKey, sha256_hex};

const HEADER: &[u8] = b"Strato cache v2\n";
const MANIFEST: &str = "manifest.bin";
const OWNER: &str = ".strato-owned";

/// File-backed cache storage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CacheStorage {
    root: Utf8PathBuf,
}

impl CacheStorage {
    /// Create storage rooted at `root`.
    #[must_use]
    pub fn new(mut root: Utf8PathBuf) -> Self {
        root.push("strato-v2");
        Self { root }
    }

    /// Atomically publish one artifact.
    pub fn write(&self, key: &StorageKey, artifact: &CacheArtifact) -> Result<(), StorageError> {
        self.publish(&self.path_for(key), artifact)
    }

    /// Treat missing, damaged, or outdated artifacts as cache misses.
    pub fn read(&self, key: &StorageKey) -> Result<Option<CacheArtifact>, StorageError> {
        Ok(self
            .load::<CacheArtifact>(&self.path_for(key))?
            .filter(|artifact| artifact.kind() == key.kind))
    }

    /// Atomically publish the manifest after the artifacts.
    pub fn write_manifest(&self, manifest: &CacheManifest) -> Result<(), StorageError> {
        self.publish(&self.root.join(MANIFEST), manifest)
    }

    /// Return a valid cache manifest, if present.
    pub fn read_manifest(&self) -> Result<Option<CacheManifest>, StorageError> {
        self.load(&self.root.join(MANIFEST))
    }

    /// Only remove Strato files. The configured directory may contain arbitrary user data.
    pub fn clear(&self) -> Result<(), StorageError> {
        if !self.available()? {
            return Ok(());
        }
        for entry in fs::read_dir(&self.root)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            if name != MANIFEST
                && !name.strip_suffix(".bin").is_some_and(|digest| {
                    digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit())
                })
            {
                continue;
            }
            if entry.file_type()?.is_file() && has_header(&entry.path())? {
                fs::remove_file(entry.path())?;
            }
        }
        Ok(())
    }

    fn available(&self) -> io::Result<bool> {
        for component in self.root.ancestors().skip(1) {
            if component.is_symlink() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("Refusing to follow a symlink in cache path: {component}"),
                ));
            }
        }
        match fs::symlink_metadata(&self.root) {
            Ok(meta) if meta.is_dir() => {
                let owner = self.root.join(OWNER);
                match fs::symlink_metadata(&owner) {
                    Ok(info) if info.is_file() => has_header(owner.as_std_path()),
                    Ok(_) => Ok(false),
                    Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
                    Err(e) => Err(e),
                }
            }
            Ok(_) => Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "Cache namespace must be a directory, not a link or file: {}",
                    self.root
                ),
            )),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e),
        }
    }

    fn prepare_namespace(&self) -> io::Result<bool> {
        if self.available()? {
            return Ok(true);
        }
        if self.root.try_exists()? {
            // A parallel worker may have published a complete namespace since
            // the first check. Only proceed if that directory is marked.
            return self.available();
        }
        let parent = self.root.parent().expect("namespace has parent");
        fs::create_dir_all(parent)?;
        let staging = tempfile::tempdir_in(parent)?;
        fs::write(staging.path().join(OWNER), HEADER)?;
        if let Err(error) = fs::rename(staging.path(), &self.root)
            && !self.available()?
        {
            return Err(error);
        }
        Ok(true)
    }

    fn publish(&self, path: &Utf8Path, value: &impl Serialize) -> Result<(), StorageError> {
        if !self.prepare_namespace()? {
            return Ok(());
        }
        let bytes = serde_json::to_vec(value)?;
        let mut temp = tempfile::NamedTempFile::new_in(&self.root)?;
        temp.write_all(HEADER)?;
        temp.write_all(sha256_hex(&bytes).as_bytes())?;
        temp.write_all(&bytes)?;
        temp.persist(path).map_err(|e| e.error)?;
        Ok(())
    }

    fn load<T: DeserializeOwned>(&self, path: &Utf8Path) -> Result<Option<T>, StorageError> {
        if !self.available()? {
            return Ok(None);
        }
        match fs::symlink_metadata(path) {
            Ok(meta) if !meta.is_file() => return Ok(None),
            Ok(_) => (),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        }
        let bytes = match fs::read(path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        let Some((digest, payload)) = bytes
            .strip_prefix(HEADER)
            .and_then(|b| b.split_at_checked(64))
        else {
            return Ok(None);
        };
        if digest != sha256_hex(payload).as_bytes() {
            return Ok(None);
        }
        Ok(serde_json::from_slice(payload).ok())
    }

    fn path_for(&self, key: &StorageKey) -> Utf8PathBuf {
        let digest = sha256_hex(format!("{}:{}", key.kind.as_str(), key.key).as_bytes());
        self.root.join(format!("{digest}.bin"))
    }
}

fn has_header(path: &Path) -> io::Result<bool> {
    let mut header = [0; HEADER.len()];
    match fs::File::open(path)?.read_exact(&mut header) {
        Ok(()) => Ok(header == HEADER),
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => Ok(false),
        Err(e) => Err(e),
    }
}

/// Cache storage errors.
#[derive(Debug, Error)]
pub enum StorageError {
    /// I/O failure.
    #[error(transparent)]
    Io(#[from] io::Error),
    /// Serialization failure.
    #[error(transparent)]
    Serialize(#[from] serde_json::Error),
    /// Non-UTF-8 root path.
    #[error("cache path is not valid UTF-8: {0}")]
    NonUtf8Path(String),
}

impl TryFrom<&Path> for CacheStorage {
    type Error = StorageError;

    fn try_from(path: &Path) -> Result<Self, Self::Error> {
        let root = Utf8Path::from_path(path)
            .ok_or_else(|| StorageError::NonUtf8Path(path.display().to_string()))?
            .to_path_buf();
        Ok(Self::new(root))
    }
}
