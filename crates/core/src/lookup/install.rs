//! Getting the tools onto the machine: a pinned `uv`, checked against its published hash,
//! installs a private Python and the tools into versioned folders under Relay's own
//! data. Nothing goes on `PATH`, nothing needs admin rights, no system Python or tool is used.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::process::{self, Ran};
use crate::log;
use crate::store::{create_private_dir, write_atomic};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Tool {
    YtDlp,
    Streamlink,
}

impl Tool {
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::YtDlp => "yt-dlp",
            Self::Streamlink => "streamlink",
        }
    }

    fn wanted(self) -> &'static str {
        match self {
            Self::YtDlp => "yt-dlp[default,curl-cffi,deno]",
            Self::Streamlink => "streamlink",
        }
    }
}

/// How many days a package has to be out before Relay installs it, so that a bad one can be
/// found and withdrawn first.
const WAIT_DAYS: u64 = 10;
/// These don't wait: YouTube and Twitch stop working until they follow a change there.
/// yt-dlp asks for one exact version of yt-dlp-ejs.
const FRESH: [&str; 3] = ["yt-dlp", "yt-dlp-ejs", "streamlink"];

const PYTHON: &str = "3.13";
const UV_VERSION: &str = "0.13.13";

/// uv's release archive for this platform and its SHA-256 from the release's `sha256.sum`.
/// Moving uv to a new version means changing `UV_VERSION` and every hash here.
fn uv_asset() -> Option<(&'static str, &'static str)> {
    let asset = if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        (
            "uv-x86_64-unknown-linux-gnu.tar.gz",
            "f5721ccf97321af0b405ca7d615a830a332848e3dfb293bcd93e95c829ab37a9",
        )
    } else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
        (
            "uv-aarch64-unknown-linux-gnu.tar.gz",
            "0fde2c32458c8679c6abfd391a99a3c313527d777859ac2331aa9882bff0aa9e",
        )
    } else if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
        (
            "uv-x86_64-pc-windows-msvc.zip",
            "b656d0fee47bfac6d2656743c74131b248aaadcfa7359fa0b0c05b07d8ed576a",
        )
    } else if cfg!(all(target_os = "windows", target_arch = "aarch64")) {
        (
            "uv-aarch64-pc-windows-msvc.zip",
            "c01879cbb34ff21add63abe9a3ff44ce164eebf630b559b9a0fc3776604a86b9",
        )
    } else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        (
            "uv-aarch64-apple-darwin.tar.gz",
            "9e859ab62a9ad9a37ad8f33bb6982fd1529f1d6cd166355b77eb30fec703a5e5",
        )
    } else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
        (
            "uv-x86_64-apple-darwin.tar.gz",
            "3d03adbdd9f943190a6cc21042396d084f5389a2f2fdeea947616ed8f39d90f5",
        )
    } else {
        return None;
    };
    Some(asset)
}

const EXE: &str = if cfg!(windows) { ".exe" } else { "" };
const BIN: &str = if cfg!(windows) { "Scripts" } else { "bin" };

/// Why staging failed.
#[derive(Debug)]
pub(crate) enum StageError {
    /// The network could not be reached.
    Offline(String),
    /// Anything else: a bad download, a failed install, a tool that does not run.
    Broken(String),
    /// No tools are published for this kind of computer.
    Unsupported,
}

impl std::fmt::Display for StageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StageError::Offline(why) => write!(f, "offline: {why}"),
            StageError::Broken(why) => f.write_str(why),
            StageError::Unsupported => f.write_str("no uv build for this platform"),
        }
    }
}

/// The folders under the tools directory.
#[derive(Clone, Debug)]
pub(crate) struct Layout {
    root: PathBuf,
    child: bool,
}

/// One installed environment: Python with the tools, in a folder that never moves (its
/// launchers name it).
#[derive(Clone, Debug)]
pub(crate) struct Env {
    pub(crate) name: String,
    pub(crate) dir: PathBuf,
    pub(crate) version: String,
}

impl Env {
    pub(super) fn program(&self, tool: Tool) -> PathBuf {
        self.dir.join(BIN).join(format!("{}{EXE}", tool.name()))
    }

    pub(crate) fn deno(&self) -> PathBuf {
        self.dir.join(BIN).join(format!("deno{EXE}"))
    }

    pub(super) fn python(&self) -> PathBuf {
        self.dir.join(BIN).join(format!("python{EXE}"))
    }

    /// yt-dlp's cache. Another version may not be able to read it, so each has its own.
    pub(super) fn cache(&self) -> PathBuf {
        self.dir.join("cache")
    }

    fn requirements(&self) -> PathBuf {
        self.dir.join("requirements.txt")
    }

    pub(crate) fn same_packages(&self, requirements: &str) -> bool {
        let Ok(installed) = std::fs::read_to_string(self.requirements()) else {
            return false;
        };
        // Older numbered folders include both tools. Keep using one until a package
        // needed by this tool changes, even if the other tool has already moved on.
        if self.name.bytes().all(|b| b.is_ascii_digit()) {
            return requirements
                .lines()
                .filter(|line| line.contains("=="))
                .all(|line| installed.lines().any(|old| old == line));
        }
        installed == requirements
    }

    fn streamlink_version(&self) -> Option<String> {
        let requirements = std::fs::read_to_string(self.requirements()).ok()?;
        version_in(&requirements, Tool::Streamlink).map(str::to_owned)
    }

    /// Packages published after this moment were left out of this environment.
    fn cutoff(&self) -> Option<SystemTime> {
        std::fs::metadata(self.requirements())
            .and_then(|file| file.modified())
            .ok()
    }
}

/// The version of `tool` that `requirements` name.
fn version_in(requirements: &str, tool: Tool) -> Option<&str> {
    let prefix = format!("{}==", tool.name());
    requirements
        .lines()
        .find_map(|line| line.strip_prefix(&prefix))?
        .split_whitespace()
        .next()
}

/// The packages to install, each with its version and hashes.
pub(super) struct Packages {
    pub(super) requirements: String,
    /// Those published later were left out, except [`FRESH`] ones.
    cutoff: SystemTime,
}

/// Which environment is in use, and the one before it for a roll-back.
#[derive(Debug, Default, Serialize, Deserialize)]
struct ActiveFile {
    current: String,
    current_version: String,
    previous: Option<String>,
    previous_version: Option<String>,
}

pub(crate) struct Active {
    pub(crate) current: Env,
    pub(crate) previous: Option<Env>,
}

impl Layout {
    pub(crate) fn new(root: &Path, child: bool) -> Layout {
        Layout {
            root: root.to_path_buf(),
            child,
        }
    }

    pub(crate) fn command(&self, program: &Path) -> tokio::process::Command {
        process::command(program, self.child)
    }

    fn uv(&self) -> PathBuf {
        self.root
            .join(format!("uv-{UV_VERSION}"))
            .join(format!("uv{EXE}"))
    }

    fn envs(&self) -> PathBuf {
        self.root.join("envs")
    }

    pub(crate) fn streamlink_cache(&self) -> PathBuf {
        self.root.join("streamlink-cache")
    }

    fn active_file(&self, tool: Tool) -> PathBuf {
        self.root.join(format!("active-{}.json", tool.name()))
    }

    fn env(&self, name: &str, version: &str) -> Env {
        Env {
            name: name.to_owned(),
            dir: self.envs().join(name),
            version: version.to_owned(),
        }
    }

    fn record(&self, tool: Tool) -> Option<ActiveFile> {
        let (bytes, legacy) = match std::fs::read(self.active_file(tool)) {
            Ok(bytes) => (bytes, false),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                (std::fs::read(self.root.join("active.json")).ok()?, true)
            }
            Err(_) => return None,
        };
        let mut file: ActiveFile = serde_json::from_slice(&bytes).ok()?;
        // The combined file recorded only yt-dlp's version.
        if legacy && tool == Tool::Streamlink {
            let version = |name: &str| {
                self.env(name, "")
                    .streamlink_version()
                    .unwrap_or_else(|| "unknown".into())
            };
            file.previous_version = file.previous.as_deref().map(version);
            file.current_version = version(&file.current);
        }
        Some(file)
    }

    pub(super) fn active(&self, tool: Tool) -> Option<Active> {
        let file = self.record(tool)?;
        let current = self.env(&file.current, &file.current_version);
        if !current.program(tool).is_file() {
            return None;
        }
        let previous = file
            .previous
            .zip(file.previous_version)
            .map(|(name, version)| self.env(&name, &version))
            .filter(|env| env.program(tool).is_file());
        Some(Active { current, previous })
    }

    pub(super) fn activate(
        &self,
        tool: Tool,
        current: &Env,
        previous: Option<&Env>,
    ) -> std::io::Result<()> {
        let file = ActiveFile {
            current: current.name.clone(),
            current_version: current.version.clone(),
            previous: previous.map(|env| env.name.clone()),
            previous_version: previous.map(|env| env.version.clone()),
        };
        let bytes = serde_json::to_vec(&file).map_err(std::io::Error::other)?;
        write_atomic(&self.active_file(tool), &bytes)
    }

    /// Each updater owns its own prefix, including any interrupted builds. Numbered
    /// folders can be shared, so check both records before deleting one.
    pub(super) fn clean(&self, tool: Tool) {
        let Some(active) = self.record(tool) else {
            return;
        };
        let other = self.record(match tool {
            Tool::YtDlp => Tool::Streamlink,
            Tool::Streamlink => Tool::YtDlp,
        });
        let prefix = format!("{}-", tool.name());
        if let Ok(entries) = std::fs::read_dir(self.envs()) {
            for entry in entries.flatten() {
                let name = entry.file_name();
                let Some(name) = name.to_str() else { continue };
                let shared = name.bytes().all(|b| b.is_ascii_digit()) && other.is_some();
                let needed =
                    |a: &ActiveFile| a.current == name || a.previous.as_deref() == Some(name);
                if (shared || name.starts_with(&prefix))
                    && !needed(&active)
                    && !other.as_ref().is_some_and(needed)
                {
                    let _ = std::fs::remove_dir_all(entry.path());
                }
            }
        }
    }

    /// A uv command that sees only Relay's own folders.
    fn uv_command(&self) -> tokio::process::Command {
        let mut command = self.command(&self.uv());
        for (key, _) in std::env::vars_os() {
            let key = key.to_string_lossy();
            if ["UV_", "PIP_", "PYTHON", "VIRTUAL_ENV", "CONDA"]
                .iter()
                .any(|prefix| key.starts_with(prefix))
            {
                command.env_remove(key.as_ref());
            }
        }
        command
            .env("UV_CACHE_DIR", self.root.join("uv-cache"))
            .env("UV_PYTHON_INSTALL_DIR", self.root.join("python"))
            .env("UV_PYTHON_INSTALL_BIN", "0")
            .env("UV_PYTHON_INSTALL_REGISTRY", "0")
            .env("UV_MANAGED_PYTHON", "1")
            .env("UV_PYTHON_DOWNLOADS", "automatic")
            .env("UV_NO_CONFIG", "1")
            .env("UV_NO_PROGRESS", "1");
        command
    }

    async fn run_uv(&self, args: &[&str], limit: Duration) -> Result<Ran, StageError> {
        let mut command = self.uv_command();
        command.args(args);
        let ran = process::run(command, limit)
            .await
            .map_err(|e| StageError::Broken(format!("uv {}: {e}", args.join(" "))))?;
        if ran.success {
            return Ok(ran);
        }
        let why = format!("uv {} failed: {}", args.join(" "), ran.stderr.trim());
        Err(if looks_offline(&ran.stderr) {
            StageError::Offline(why)
        } else {
            StageError::Broken(why)
        })
    }

    pub(crate) fn has_uv(&self) -> bool {
        self.uv().is_file()
    }

    /// Step 1: the installer.
    pub(crate) async fn fetch_uv(&self, http: &reqwest::Client) -> Result<(), StageError> {
        let (asset, sha256) = uv_asset().ok_or(StageError::Unsupported)?;
        let url = format!("https://github.com/astral-sh/uv/releases/download/{UV_VERSION}/{asset}");
        let bytes = download(http, &url).await?;
        let got = hex(&Sha256::digest(&bytes));
        if got != sha256 {
            return Err(StageError::Broken(format!(
                "{asset}: SHA-256 {got} is not the published {sha256}"
            )));
        }
        let target = self.uv();
        tokio::task::spawn_blocking(move || unpack_uv(&bytes, &target))
            .await
            .map_err(|e| StageError::Broken(e.to_string()))?
            .map_err(|e| StageError::Broken(format!("unpacking {asset}: {e}")))
    }

    /// Step 2: Python, checked by uv against the hashes it was built with.
    pub(crate) async fn fetch_python(&self) -> Result<(), StageError> {
        self.run_uv(&["python", "install", PYTHON], Duration::from_secs(600))
            .await
            .map(drop)
    }

    /// The newest version of the tool, with packages that have been out for [`WAIT_DAYS`].
    /// When it needs a newer one, the wait gets shorter until it can be had. Packages that
    /// `current` already has stay, however new they are.
    pub(super) async fn resolve(
        &self,
        tool: Tool,
        current: Option<&Env>,
    ) -> Result<Packages, StageError> {
        let now = SystemTime::now();
        let newest = self.compile(tool, tool.wanted(), None).await?;
        let version = version_in(&newest, tool)
            .ok_or_else(|| StageError::Broken(format!("no {} to install", tool.name())))?;
        let wanted = format!("{}=={version}", tool.wanted());
        let had = current
            .and_then(Env::cutoff)
            .and_then(|cutoff| now.duration_since(cutoff).ok())
            .unwrap_or(Duration::MAX);
        for days in (1..=WAIT_DAYS).rev() {
            let wait = Duration::from_secs(days * 24 * 60 * 60).min(had);
            match self.compile(tool, &wanted, Some(wait)).await {
                Ok(requirements) => {
                    return Ok(Packages {
                        requirements,
                        cutoff: now - wait,
                    });
                }
                // uv's words when the packages can't go together.
                Err(StageError::Broken(why)) if why.contains("No solution found") => {}
                Err(e) => return Err(e),
            }
        }
        Ok(Packages {
            requirements: newest,
            cutoff: now,
        })
    }

    /// The versions that `wanted` comes to, each with the hashes the package index publishes.
    /// Built packages only, here and at install: building a source package would run its own
    /// code before any hash is checked.
    async fn compile(
        &self,
        tool: Tool,
        wanted: &str,
        wait: Option<Duration>,
    ) -> Result<String, StageError> {
        let file = self.root.join(format!("wanted-{}.txt", tool.name()));
        write_atomic(&file, wanted.as_bytes()).map_err(|e| StageError::Broken(e.to_string()))?;
        let mut args: Vec<String> = [
            "pip",
            "compile",
            "--quiet",
            "--generate-hashes",
            "--only-binary",
            ":all:",
            "--no-header",
            "--no-annotate",
            "--python",
            PYTHON,
            &file.to_string_lossy(),
        ]
        .map(str::to_owned)
        .into();
        if let Some(wait) = wait {
            args.push(format!("--exclude-newer={} seconds", wait.as_secs()));
            args.extend(FRESH.map(|name| format!("--exclude-newer-package={name}=false")));
        }
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let ran = self.run_uv(&args, Duration::from_secs(120)).await?;
        String::from_utf8(ran.stdout).map_err(|e| StageError::Broken(e.to_string()))
    }

    /// Drops the downloads kept of `old`'s packages that aren't in `requirements`, or every
    /// version ever used would stay. `old` has files of its own. uv waits while another
    /// install uses them. What it can't drop goes the next time the package changes.
    pub(super) async fn drop_replaced(&self, old: &Env, requirements: &str) {
        let installed = std::fs::read_to_string(old.requirements()).unwrap_or_default();
        let replaced: Vec<&str> = installed
            .lines()
            .filter(|line| line.contains("==") && !requirements.lines().any(|new| new == *line))
            .filter_map(|line| line.split(['[', '=']).next())
            .collect();
        // Without a name uv drops everything.
        if replaced.is_empty() {
            return;
        }
        let args = [&["cache", "clean", "--quiet"], &replaced[..]].concat();
        if let Err(e) = self.run_uv(&args, Duration::from_secs(120)).await {
            log::warn(format_args!("{e}"));
        }
    }

    /// Step 3: a new environment with exactly `packages`, every download checked against
    /// its hash. It is not in use until [`Layout::activate`].
    pub(super) async fn build(&self, tool: Tool, packages: &Packages) -> Result<Env, StageError> {
        let broken = |e: std::io::Error| StageError::Broken(e.to_string());
        create_private_dir(&self.envs()).map_err(broken)?;
        let id = getrandom::u64().map_err(|e| StageError::Broken(e.to_string()))?;
        let mut env = self.env(&format!("{}-{id}", tool.name()), "");
        std::fs::create_dir(&env.dir).map_err(broken)?;
        let dir = env.dir.to_string_lossy().into_owned();
        let result = async {
            self.run_uv(
                &["venv", "--quiet", "--python", PYTHON, &dir],
                Duration::from_secs(600),
            )
            .await?;
            write_atomic(&env.requirements(), packages.requirements.as_bytes()).map_err(broken)?;
            // For `Env::cutoff`. Earlier versions of Relay left the time of the install, which
            // is right for them: they took the newest packages.
            let _ = std::fs::File::options()
                .write(true)
                .open(env.requirements())
                .and_then(|file| file.set_modified(packages.cutoff));
            let requirements = env.requirements().to_string_lossy().into_owned();
            self.run_uv(
                &[
                    "pip",
                    "install",
                    "--quiet",
                    "--python",
                    &dir,
                    "--require-hashes",
                    "--only-binary",
                    ":all:",
                    "--requirement",
                    &requirements,
                ],
                Duration::from_secs(900),
            )
            .await?;
            env.version = version_of(self, &env.program(tool)).await?;
            Ok(())
        }
        .await;
        match result {
            Ok(()) => Ok(env),
            Err(e) => {
                let _ = std::fs::remove_dir_all(&env.dir);
                Err(e)
            }
        }
    }
}

/// The first check of a new environment: each tool starts and says its version.
async fn version_of(layout: &Layout, program: &Path) -> Result<String, StageError> {
    let name = program
        .file_stem()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut command = layout.command(program);
    command.arg("--version");
    let ran = process::run(command, Duration::from_secs(60))
        .await
        .map_err(|e| StageError::Broken(format!("{name} --version: {e}")))?;
    let version = String::from_utf8_lossy(&ran.stdout).trim().to_owned();
    if !ran.success || version.is_empty() {
        return Err(StageError::Broken(format!(
            "{name} --version failed: {}",
            ran.stderr.trim()
        )));
    }
    Ok(version
        .strip_prefix(&name)
        .and_then(|rest| rest.strip_prefix(' '))
        .unwrap_or(&version)
        .to_owned())
}

fn looks_offline(stderr: &str) -> bool {
    let stderr = stderr.to_ascii_lowercase();
    [
        "dns error",
        "error sending request",
        "failed to fetch",
        "connection refused",
        "network is unreachable",
        "timed out",
        "failed to lookup address",
    ]
    .iter()
    .any(|sign| stderr.contains(sign))
}

async fn download(http: &reqwest::Client, url: &str) -> Result<Vec<u8>, StageError> {
    let fail = |e: reqwest::Error| {
        if e.is_connect() || e.is_timeout() || e.is_request() {
            StageError::Offline(format!("{url}: {e}"))
        } else {
            StageError::Broken(format!("{url}: {e}"))
        }
    };
    let response = http
        .get(url)
        .timeout(Duration::from_secs(600))
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(fail)?;
    Ok(response.bytes().await.map_err(fail)?.to_vec())
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Takes the `uv` executable out of the release archive and nothing else.
fn unpack_uv(archive: &[u8], target: &Path) -> std::io::Result<()> {
    let dir = target
        .parent()
        .ok_or_else(|| std::io::Error::other("no folder"))?;
    create_private_dir(dir)?;
    let wanted = format!("uv{EXE}");
    let bytes = find_in_archive(archive, &wanted)?
        .ok_or_else(|| std::io::Error::other(format!("{wanted} is not in the archive")))?;
    write_atomic(target, &bytes)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(target, std::fs::Permissions::from_mode(0o700))?;
    }
    log::info(format_args!("installed uv {UV_VERSION}"));
    Ok(())
}

#[cfg(unix)]
fn find_in_archive(archive: &[u8], wanted: &str) -> std::io::Result<Option<Vec<u8>>> {
    use std::io::Read;
    let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(archive));
    for entry in tar.entries()? {
        let mut entry = entry?;
        if entry.path()?.file_name().is_some_and(|name| name == wanted) {
            let mut bytes = Vec::new();
            entry.read_to_end(&mut bytes)?;
            return Ok(Some(bytes));
        }
    }
    Ok(None)
}

#[cfg(windows)]
fn find_in_archive(archive: &[u8], wanted: &str) -> std::io::Result<Option<Vec<u8>>> {
    use std::io::Read;
    let mut zip =
        zip::ZipArchive::new(std::io::Cursor::new(archive)).map_err(std::io::Error::other)?;
    for index in 0..zip.len() {
        let mut file = zip.by_index(index).map_err(std::io::Error::other)?;
        let name = file.name().map_err(std::io::Error::other)?;
        if Path::new(name.as_ref())
            .file_name()
            .is_some_and(|name| name == wanted)
        {
            let mut bytes = Vec::new();
            file.read_to_end(&mut bytes)?;
            return Ok(Some(bytes));
        }
    }
    Ok(None)
}
