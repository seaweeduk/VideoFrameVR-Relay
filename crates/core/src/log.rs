//! Debug output goes only to stderr. The private log takes selected fields at the source:
//! never pass it a command, snapshot, error message, address or tool output.

use std::fmt::{Arguments, Write as _};
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::Path;
use std::sync::{Arc, Weak, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use crate::store::{Store, create_private_dir};
use crate::time;

pub(crate) fn info(line: Arguments<'_>) {
    eprintln!("[relay] {line}");
}

pub(crate) fn warn(line: Arguments<'_>) {
    eprintln!("[relay] warning: {line}");
}

const NAMES: [&str; 4] = ["relay.log", "relay.1.log", "relay.2.log", "relay.3.log"];
const LIMIT: u64 = 256 * 1024;
const FLUSH: Duration = Duration::from_secs(1);

enum Event {
    Line(String),
    Read(mpsc::Sender<io::Result<Vec<u8>>>),
}

/// Only Relay owns the sender. Tasks still winding down cannot keep a profile open.
pub(crate) struct Session {
    sender: Option<Arc<mpsc::SyncSender<Event>>>,
    worker: Option<thread::JoinHandle<()>>,
}

#[derive(Clone)]
pub(crate) struct Log(Weak<mpsc::SyncSender<Event>>);

impl Log {
    pub(crate) fn record(&self, line: impl Into<String>) {
        if let Some(sender) = self.0.upgrade() {
            let _ = sender.try_send(Event::Line(line.into()));
        }
    }
}

impl Session {
    pub(crate) fn start(store: Store) -> (Session, Log) {
        let (sender, events) = mpsc::sync_channel(128);
        let sender = Arc::new(sender);
        let log = Log(Arc::downgrade(&sender));
        let worker = thread::Builder::new()
            .name("relay-log".into())
            .spawn(move || {
                // Hold the store lock until the last write.
                if let Err(e) = write_log(store.data_dir(), events) {
                    warn(format_args!("diagnostics unavailable: {e}"));
                }
            })
            .ok();
        (
            Session {
                sender: Some(sender),
                worker,
            },
            log,
        )
    }

    pub(crate) fn read(&self) -> io::Result<Vec<u8>> {
        let (reply, answer) = mpsc::channel();
        let unavailable = || io::Error::other("diagnostics unavailable");
        self.sender
            .as_ref()
            .ok_or_else(unavailable)?
            .send(Event::Read(reply))
            .map_err(|_| unavailable())?;
        answer.recv().map_err(|_| unavailable())?
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.sender.take();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn write_log(data: &Path, events: mpsc::Receiver<Event>) -> io::Result<()> {
    let dir = Directory::open(&data.join("logs"))?;
    let mut previous = None;
    let mut written = 0;
    let mut window = Instant::now();
    while let Ok(mut event) = events.recv() {
        let mut batch = String::new();
        let started = Instant::now();
        let reply = loop {
            let line = match event {
                Event::Read(reply) => break Some(reply),
                Event::Line(line) => line,
            };
            // Keep state changes (including quick reconnects) and bound noisy retries.
            if window.elapsed() >= Duration::from_secs(10) {
                previous = None;
                written = 0;
                window = Instant::now();
            }
            if line.len() <= 512 && written < 64 && previous.as_ref() != Some(&line) {
                let now = time::now();
                let (y, m, d) = time::civil(now);
                let (h, min, s) = (now / 3600 % 24, now / 60 % 60, now % 60);
                let _ = writeln!(batch, "{y:04}-{m:02}-{d:02}T{h:02}:{min:02}:{s:02}Z {line}");
                previous = Some(line);
                written += 1;
            }
            let remaining = FLUSH.saturating_sub(started.elapsed());
            if remaining.is_zero() || batch.len() >= 8192 {
                break None;
            }
            let Ok(next) = events.recv_timeout(remaining) else {
                break None;
            };
            event = next;
        };
        dir.append(&batch)?;
        if let Some(reply) = reply {
            let _ = reply.send(dir.read());
        }
    }
    Ok(())
}

// On Unix, pin the private directory: a later replacement must never redirect an export.
#[cfg(unix)]
struct Directory(File);
#[cfg(not(unix))]
struct Directory(std::path::PathBuf);

impl Directory {
    fn open(path: &Path) -> io::Result<Self> {
        create_private_dir(path)?;
        #[cfg(unix)]
        {
            use rustix::fs::{Mode, OFlags};
            use std::os::unix::fs::{MetadataExt, PermissionsExt};
            let flags = OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
            let dir = File::from(rustix::fs::open(path, flags, Mode::empty())?);
            let metadata = dir.metadata()?;
            if metadata.uid() != rustix::process::geteuid().as_raw() {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            if metadata.mode() & 0o077 != 0 {
                dir.set_permissions(std::fs::Permissions::from_mode(0o700))?;
            }
            Ok(Self(dir))
        }
        #[cfg(not(unix))]
        {
            Ok(Self(path.to_owned()))
        }
    }

    fn file(&self, name: &str, append: bool) -> io::Result<(File, u64)> {
        #[cfg(unix)]
        let file = {
            use rustix::fs::{Mode, OFlags, openat};
            let mut flags = OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
            if append {
                flags |= OFlags::WRONLY | OFlags::CREATE | OFlags::APPEND;
            }
            File::from(openat(&self.0, name, flags, Mode::RUSR | Mode::WUSR)?)
        };
        #[cfg(not(unix))]
        let file = {
            if !self.0.symlink_metadata()?.is_dir() {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            let mut options = File::options();
            #[cfg(windows)]
            std::os::windows::fs::OpenOptionsExt::custom_flags(&mut options, 0x00200000); // FILE_FLAG_OPEN_REPARSE_POINT
            options
                .read(!append)
                .append(append)
                .create(append)
                .open(self.0.join(name))?
        };
        let meta = file.metadata()?;
        if !meta.is_file() || meta.len() > LIMIT {
            return Err(io::ErrorKind::InvalidData.into());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::{MetadataExt, PermissionsExt};
            if meta.nlink() != 1 || meta.uid() != rustix::process::geteuid().as_raw() {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            if meta.mode() & 0o077 != 0 {
                file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
            }
        }
        Ok((file, meta.len()))
    }

    fn append(&self, batch: &str) -> io::Result<()> {
        if batch.is_empty() {
            return Ok(());
        }
        let (mut file, size) = self.file(NAMES[0], true)?;
        if size + batch.len() as u64 > LIMIT {
            drop(file);
            self.rotate()?;
            let (mut fresh, size) = self.file(NAMES[0], true)?;
            if size != 0 {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
            return fresh.write_all(batch.as_bytes());
        }
        file.write_all(batch.as_bytes())
    }

    fn rotate(&self) -> io::Result<()> {
        for pair in NAMES.windows(2).rev() {
            #[cfg(unix)]
            let result =
                rustix::fs::renameat(&self.0, pair[0], &self.0, pair[1]).map_err(io::Error::from);
            #[cfg(not(unix))]
            let result = std::fs::rename(self.0.join(pair[0]), self.0.join(pair[1]));
            match result {
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                other => other?,
            }
        }
        Ok(())
    }

    fn read(&self) -> io::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        for name in NAMES.iter().rev() {
            match self.file(name, false) {
                Ok((file, _)) => {
                    file.take(LIMIT).read_to_end(&mut bytes)?;
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
        }
        Ok(bytes)
    }
}
