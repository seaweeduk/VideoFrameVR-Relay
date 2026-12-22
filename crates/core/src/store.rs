//! Settings and state on disk, in the platform's standard places, written atomically and
//! readable by the user only. Secrets go through [`Secrets`].

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::{APP_ID, log};

/// Where a document lives: kept state, or a cache that can be rebuilt.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Place {
    Data,
    Cache,
}

#[derive(Clone, Debug)]
pub(crate) struct Store {
    data: PathBuf,
    cache: PathBuf,
    tools: PathBuf,
    /// For each document saved in the background: the last save asked for and the last
    /// written.
    writes: Arc<Mutex<HashMap<PathBuf, (u64, u64)>>>,
    /// Held while any copy of the store lives, so one program at a time uses these folders.
    _lock: Arc<fs::File>,
}

/// Why the store could not be opened.
#[derive(Debug)]
pub(crate) enum OpenError {
    /// Another program holds the folders.
    Busy,
    Io(io::Error),
}

impl std::fmt::Display for OpenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            OpenError::Busy => f.write_str("the data folder is locked by another program"),
            OpenError::Io(e) => e.fmt(f),
        }
    }
}

impl Store {
    /// The platform's places, or everything under `root` when one is given (a portable or
    /// throwaway setup). Locks them for as long as the store lives.
    pub(crate) fn open(root: Option<&Path>) -> Result<Store, OpenError> {
        let (data, cache, tools) = match root {
            Some(root) => (root.join("data"), root.join("cache"), root.join("tools")),
            None => {
                let (qualifier, rest) = APP_ID.rsplit_once('.').unwrap_or(("", APP_ID));
                let (qualifier, organisation) = qualifier.rsplit_once('.').unwrap_or(("", ""));
                let dirs = directories::ProjectDirs::from(qualifier, organisation, rest)
                    .ok_or_else(|| OpenError::Io(io::Error::other("no home folder")))?;
                (
                    dirs.data_dir().to_path_buf(),
                    dirs.cache_dir().to_path_buf(),
                    // Large and machine-specific: never in a roaming profile.
                    dirs.data_local_dir().join("tools"),
                )
            }
        };
        for dir in [&data, &cache, &tools] {
            create_private_dir(dir).map_err(OpenError::Io)?;
        }
        let mut options = fs::OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let lock = options.open(data.join("lock")).map_err(OpenError::Io)?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(fs::TryLockError::WouldBlock) => return Err(OpenError::Busy),
            Err(fs::TryLockError::Error(e)) => return Err(OpenError::Io(e)),
        }
        Ok(Store {
            data,
            cache,
            tools,
            writes: Arc::default(),
            _lock: Arc::new(lock),
        })
    }

    pub(crate) fn data_dir(&self) -> &Path {
        &self.data
    }

    pub(crate) fn tools_dir(&self) -> &Path {
        &self.tools
    }

    fn path(&self, place: Place, name: &str) -> PathBuf {
        match place {
            Place::Data => self.data.join(name),
            Place::Cache => self.cache.join(name),
        }
    }

    /// A saved document, or `None` when it is missing or unreadable (logged).
    pub(crate) fn load<T: DeserializeOwned>(&self, place: Place, name: &str) -> Option<T> {
        let path = self.path(place, name);
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return None,
            Err(e) => {
                log::warn(format_args!("can't read {}: {e}", path.display()));
                return None;
            }
        };
        match serde_json::from_slice(&bytes) {
            Ok(value) => Some(value),
            Err(e) => {
                log::warn(format_args!("ignoring damaged {}: {e}", path.display()));
                None
            }
        }
    }

    pub(crate) fn save<T: Serialize>(&self, place: Place, name: &str, value: &T) -> io::Result<()> {
        let bytes = serde_json::to_vec(value).map_err(io::Error::other)?;
        write_atomic(&self.path(place, name), &bytes)
    }

    /// Saves and logs a failure: for state that is saved again on its next change.
    pub(crate) fn save_logged<T: Serialize>(&self, place: Place, name: &str, value: &T) {
        if let Err(e) = self.save(place, name, value) {
            log::warn(format_args!("can't save {name}: {e}"));
        }
    }

    /// Saves on a blocking thread, for larger documents written from async code. When saves
    /// of one document overlap, the newest wins.
    pub(crate) fn save_later<T: Serialize>(&self, place: Place, name: &'static str, value: &T) {
        let path = self.path(place, name);
        let bytes = match serde_json::to_vec(value) {
            Ok(bytes) => bytes,
            Err(e) => return log::warn(format_args!("can't save {name}: {e}")),
        };
        let writes = self.writes.clone();
        let order = {
            let mut writes = writes.lock().unwrap_or_else(|p| p.into_inner());
            let order = writes.entry(path.clone()).or_default();
            order.0 += 1;
            order.0
        };
        tokio::task::spawn_blocking(move || {
            let mut writes = writes.lock().unwrap_or_else(|p| p.into_inner());
            let written = &mut writes.entry(path.clone()).or_default().1;
            if *written > order {
                return;
            }
            *written = order;
            if let Err(e) = write_atomic(&path, &bytes) {
                log::warn(format_args!("can't save {name}: {e}"));
            }
        });
    }

    pub(crate) fn file_secrets(&self) -> FileSecrets {
        FileSecrets {
            path: self.data.join("secrets.json"),
            lock: Mutex::new(()),
        }
    }
}

pub(crate) fn create_private_dir(dir: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)
}

/// Writes beside the target, flushes to disk, then renames over it, so a crash leaves the
/// old file or the new one, never half of one.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::other("no file name"))?
        .to_string_lossy();
    let temp = path.with_file_name(format!(".{name}.{}.tmp", std::process::id()));
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let result = (|| {
        let mut file = options.open(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(&temp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

/// Where sign-ins are kept. The desktop keeps them in the system keyring; a relay with no
/// keyring (headless, on a headset) keeps them in a file only its user can read.
pub trait Secrets: Send + Sync {
    fn get(&self, name: &str) -> Result<Option<String>, SecretsError>;
    fn set(&self, name: &str, value: &str) -> Result<(), SecretsError>;
    fn delete(&self, name: &str) -> Result<(), SecretsError>;
}

/// A secret store that could not be used, with a sentence for the user.
#[derive(Debug)]
pub struct SecretsError(pub String);

pub(crate) struct FileSecrets {
    path: PathBuf,
    lock: Mutex<()>,
}

impl FileSecrets {
    fn read(&self) -> Result<BTreeMap<String, String>, SecretsError> {
        match fs::read(&self.path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map_err(|_| SecretsError(crate::text::secrets_damaged())),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(BTreeMap::new()),
            Err(_) => Err(SecretsError(crate::text::secrets_unreadable())),
        }
    }

    fn change(&self, edit: impl FnOnce(&mut BTreeMap<String, String>)) -> Result<(), SecretsError> {
        let _guard = self
            .lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut all = self.read()?;
        edit(&mut all);
        let bytes = serde_json::to_vec(&all)
            .map_err(|_| SecretsError(crate::text::secrets_unwritable()))?;
        write_atomic(&self.path, &bytes)
            .map_err(|_| SecretsError(crate::text::secrets_unwritable()))
    }
}

impl Secrets for FileSecrets {
    fn get(&self, name: &str) -> Result<Option<String>, SecretsError> {
        let _guard = self
            .lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Ok(self.read()?.remove(name))
    }

    fn set(&self, name: &str, value: &str) -> Result<(), SecretsError> {
        self.change(|all| {
            all.insert(name.to_owned(), value.to_owned());
        })
    }

    fn delete(&self, name: &str) -> Result<(), SecretsError> {
        self.change(|all| {
            all.remove(name);
        })
    }
}
