use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use aws_lc_rs::digest;
use reqwest::Client;
use tokio::io::AsyncWriteExt;

use super::release::{self, Installer};
use super::{Error, Result};
use Error::{Disk, Invalid};

pub(super) fn installed() -> bool {
    std::env::current_exe().is_ok_and(|exe| managed(&exe))
}

#[cfg(target_os = "linux")]
fn managed(exe: &Path) -> bool {
    let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else {
        return false;
    };
    if exe != home.join(".local/bin/videoframevr-relay") {
        return false;
    }
    let data = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .unwrap_or_else(|| home.join(".local/share"));
    let path = data.join("doc/videoframevr-relay/installed.sha256");
    let Ok(receipt) = fs::read_to_string(path) else {
        return false;
    };
    let mut lines = receipt.lines();
    if lines.next() != Some(relay_core::APP_ID) || lines.clone().count() != 6 {
        return false;
    }
    let Some(hash) = lines.next().and_then(release::decode) else {
        return false;
    };
    file_hash(exe).is_ok_and(|d| d.as_ref() == hash)
}

#[cfg(windows)]
fn managed(exe: &Path) -> bool {
    let Some(dir) = exe.parent() else {
        return false;
    };
    exe.ends_with("videoframevr-relay.exe")
        && dir.join("unins000.exe").is_file()
        && dir.join("unins000.dat").is_file()
        && dir.ends_with(relay_core::DISPLAY_NAME)
}

#[cfg(target_os = "macos")]
fn managed(exe: &Path) -> bool {
    exe == Path::new(&format!(
        "/Applications/{}.app/Contents/MacOS/videoframevr-relay",
        relay_core::DISPLAY_NAME
    ))
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn managed(_: &Path) -> bool {
    false
}

fn file_hash(path: &Path) -> std::io::Result<digest::Digest> {
    let mut file = File::open(path)?;
    let mut digest = digest::Context::new(&digest::SHA256);
    let mut buf = [0; 65536];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            return Ok(digest.finish());
        }
        digest.update(&buf[..n]);
    }
}

fn matches(path: &Path, installer: &Installer) -> bool {
    path.symlink_metadata()
        .is_ok_and(|m| m.is_file() && m.len() == installer.size)
        && file_hash(path).is_ok_and(|d| d.as_ref() == installer.hash)
}

struct Partial(PathBuf);

impl Drop for Partial {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

async fn cache(http: &Client, folder: &Path, installer: &Installer) -> Result<PathBuf> {
    let path = folder.join(&installer.name);
    if matches(&path, installer) {
        return Ok(path);
    }
    let mut response = installer.open(http).await?;
    let temp = Partial(folder.join(format!("{}.part", installer.name)));
    let _ = fs::remove_file(&temp.0);
    let mut file = tokio::fs::File::from_std(File::create_new(&temp.0).map_err(|_| Disk)?);
    let mut digest = digest::Context::new(&digest::SHA256);
    let mut size = 0;
    while let Some(chunk) = response.chunk().await.map_err(|_| Error::Network)? {
        size += chunk.len() as u64;
        if size > installer.size {
            return Err(Invalid);
        }
        digest.update(&chunk);
        file.write_all(&chunk).await.map_err(|_| Disk)?;
    }
    if size != installer.size || digest.finish().as_ref() != installer.hash {
        return Err(Invalid);
    }
    file.flush().await.map_err(|_| Disk)?;
    file.sync_all().await.map_err(|_| Disk)?;
    drop(file);
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&temp.0, fs::Permissions::from_mode(0o700)).map_err(|_| Disk)?;
    }
    fs::rename(&temp.0, &path).map_err(|_| Disk)?;
    Ok(path)
}

pub struct Staged {
    next: Installer,
    path: PathBuf,
    current: Installer,
    backup: PathBuf,
}

pub(super) async fn stage(http: &Client, folder: &Path, next: Installer) -> Result<Staged> {
    let current = release::recovery(http).await.map_err(|_| Error::Recovery)?;
    fs::create_dir_all(folder).map_err(|_| Disk)?;
    let backup = cache(http, folder, &current)
        .await
        .map_err(|_| Error::Recovery)?;
    let path = cache(http, folder, &next).await?;
    // Keep the last working installer until both replacements are safe.
    if let Ok(files) = folder.read_dir() {
        for file in files.flatten() {
            if file.path() != backup
                && file.path() != path
                && file.file_name().to_str().is_some_and(release::cache_file)
            {
                let _ = fs::remove_file(file.path());
            }
        }
    }
    Ok(Staged {
        next,
        path,
        current,
        backup,
    })
}

impl Staged {
    pub fn version(&self) -> &str {
        &self.next.version
    }

    pub(super) fn launch(self) -> Result<()> {
        if !installed() || !matches(&self.path, &self.next) || !matches(&self.backup, &self.current)
        {
            return Err(Invalid);
        }
        launch(&self.path).map_err(|_| Disk)
    }
}

fn launch(path: &Path) -> std::io::Result<()> {
    // The generated launcher checks /proc for the still-running binary.
    // Rune calls on_quit just before process exit.
    let mut command = if cfg!(target_os = "linux") {
        let mut bash = Command::new("/bin/bash");
        bash.arg("-c")
            .arg(r#"for i in {1..200}; do [[ -e /proc/$1/exe ]] || exec "$0"; sleep .05; done; exit 1"#)
            .arg(path)
            .arg(std::process::id().to_string());
        bash
    } else if cfg!(target_os = "macos") {
        let mut open = Command::new("/usr/bin/open");
        open.arg(path);
        open
    } else {
        Command::new(path)
    };
    command.stdin(Stdio::null()).spawn().map(|_| ())
}
