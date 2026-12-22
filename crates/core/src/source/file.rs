//! Video files the user chose or dropped. Relay serves them itself; it serves only
//! files given this way, never a folder.
//!
//! "The same file" is the same content: the id comes from the size and the first and last
//! 64 KiB (the OpenSubtitles hash, which the app also keys its library by). It stays the same
//! when the file is moved or renamed, so the headset keeps its place in it, and changes when
//! the file is replaced by another.
//!
//! A file is checked through the handle that is then served: what the path names when it is
//! opened must be a regular file with the content that was sent, and the bytes served come
//! from that handle, whatever the path names afterwards.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use super::{About, Entry, Given, Pending, Source};
use crate::model::{Decode, Failure, ItemId, Media, Playable, Quality, Served, ServedFile, Stream};
use crate::text;

pub(super) const NAME: &str = "file";
const CHUNK: u64 = 64 * 1024;

pub(crate) struct Files;

impl Source for Files {
    fn name(&self) -> &'static str {
        NAME
    }

    fn takes(&self, given: &Given<'_>) -> bool {
        matches!(given, Given::File(_))
    }

    fn take<'a>(&'a self, given: &'a Given<'a>) -> Pending<'a, Result<Entry, Failure>> {
        Box::pin(async move {
            let Given::File(path) = given else {
                return Err(text::unsupported_link());
            };
            let path = path.to_path_buf();
            tokio::task::spawn_blocking(move || entry(&path))
                .await
                .map_err(|_| text::file_unreadable())?
        })
    }

    fn playable<'a>(
        &'a self,
        entry: &'a Entry,
        _decode: &'a Decode,
    ) -> Pending<'a, Result<Playable, Failure>> {
        Box::pin(async move {
            let served = open(entry).await?;
            let media = Media::Served(Served::File { name: served.name });
            Ok(entry.playable(Quality::only(media), false, None))
        })
    }

    fn serve<'a>(
        &'a self,
        entry: &'a Entry,
        _decode: &'a Decode,
    ) -> Option<Pending<'a, Result<Stream, Failure>>> {
        Some(Box::pin(async move { open(entry).await.map(Stream::File) }))
    }
}

/// The sent file, opened and checked.
async fn open(entry: &Entry) -> Result<ServedFile, Failure> {
    let (path, id) = (entry.locator.clone(), entry.id.clone());
    tokio::task::spawn_blocking(move || open_checked(Path::new(&path), &id))
        .await
        .map_err(|_| text::file_unreadable())?
}

fn open_checked(path: &Path, id: &ItemId) -> Result<ServedFile, Failure> {
    let mut file = open_without_waiting(path).map_err(|_| text::file_gone())?;
    let metadata = file.metadata().map_err(|_| text::file_unreadable())?;
    if !metadata.is_file() {
        return Err(text::file_changed());
    }
    let size = metadata.len();
    let hash = oshash(&mut file, size).map_err(|_| text::file_unreadable())?;
    if ItemId::new(NAME, &hash).as_ref() != Some(id) {
        return Err(text::file_changed());
    }
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    Ok(ServedFile { file, size, name })
}

/// Opens for reading without waiting for a writer, which opening a FIFO would.
#[cfg(unix)]
fn open_without_waiting(path: &Path) -> std::io::Result<File> {
    use rustix::fs::{Mode, OFlags};
    let fd = rustix::fs::open(
        path,
        OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    Ok(File::from(fd))
}

#[cfg(not(unix))]
fn open_without_waiting(path: &Path) -> std::io::Result<File> {
    File::open(path)
}

fn entry(path: &Path) -> Result<Entry, Failure> {
    let path = path.canonicalize().map_err(|_| text::file_gone())?;
    if !path.is_file() {
        return Err(text::not_a_file());
    }
    let locator = path.to_str().ok_or_else(text::file_unreadable)?.to_owned();
    let mut file = open_without_waiting(&path).map_err(|_| text::file_unreadable())?;
    let size = file.metadata().map_err(|_| text::file_unreadable())?.len();
    let hash = oshash(&mut file, size).map_err(|_| text::file_unreadable())?;
    let name = |p: Option<&std::ffi::OsStr>| {
        p.map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    };
    Ok(Entry {
        id: ItemId::new(NAME, &hash).ok_or_else(text::file_unreadable)?,
        title: name(path.file_stem()),
        by: name(path.parent().and_then(Path::file_name)),
        picture: None,
        length: None,
        live: false,
        about: About::Nothing,
        locator,
    })
}

/// The OpenSubtitles hash: the size plus the first and last 64 KiB read as little-endian
/// 64-bit words, wrapping. Sixteen hex digits.
fn oshash(file: &mut File, size: u64) -> std::io::Result<String> {
    let mut hash = size;
    let mut add = |file: &mut File, from: u64| -> std::io::Result<()> {
        let mut buffer = vec![0u8; CHUNK.min(size) as usize];
        file.seek(SeekFrom::Start(from))?;
        file.read_exact(&mut buffer)?;
        for word in buffer.as_chunks::<8>().0 {
            hash = hash.wrapping_add(u64::from_le_bytes(*word));
        }
        Ok(())
    };
    add(file, 0)?;
    add(file, size.saturating_sub(CHUNK))?;
    Ok(format!("{hash:016x}"))
}
